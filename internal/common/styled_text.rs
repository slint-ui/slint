// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell:ignore важно nважно очень

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

#[derive(Clone, Debug, PartialEq)]
/// Styles that can be applied to text spans
#[allow(missing_docs, dead_code)]
pub enum Style {
    Emphasis,
    Strong,
    Strikethrough,
    Code,
    Link,
    Underline,
    // ARGB encoded
    Color(u32),
}

#[derive(Clone, Debug, PartialEq)]
/// A style and a text span
pub struct FormattedSpan {
    /// Span of text to style
    pub range: Range<usize>,
    /// The style to apply
    pub style: Style,
}

#[cfg(feature = "markdown")]
#[derive(Clone, Debug)]
enum ListItemType {
    Ordered(u64),
    Unordered,
}

/// A Markdown image in a paragraph.
/// The paragraph text holds its alt text, which shows in place of the image.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineImage<I> {
    /// The alt text of the image, as a range of the paragraph text
    pub range: Range<usize>,
    /// The loaded image, or `None` when the image is not loaded
    pub image: Option<I>,
    /// The index in [`StyledTextParagraph::links`] of the link around the image.
    /// The ranges alone can't tell it for an empty alt text.
    pub link: Option<usize>,
}

/// A section of styled text, split up by a linebreak
///
/// `I` is the type of a loaded image.
#[derive(Clone, Debug, PartialEq)]
pub struct StyledTextParagraph<I = ()> {
    /// The raw paragraph text
    pub text: String,
    /// Formatting styles and spans
    pub formatting: Vec<FormattedSpan>,
    /// Locations of clickable links within the paragraph
    pub links: Vec<(Range<usize>, String)>,
    /// Number of enclosing block quotes, capped at `u8::MAX`
    pub quote_depth: u8,
    /// Markdown images, in source order
    pub images: Vec<InlineImage<I>>,
}

impl<I> Default for StyledTextParagraph<I> {
    fn default() -> Self {
        Self {
            text: String::new(),
            formatting: Vec::new(),
            links: Vec::new(),
            quote_depth: 0,
            images: Vec::new(),
        }
    }
}

/// Error returned by markdown styled text parsing
#[cfg(feature = "markdown")]
#[derive(Debug, derive_more::Error, derive_more::Display)]
#[display("{kind}")]
pub struct StyledTextParseError {
    kind: StyledTextParseErrorKind,
    /// Byte range in the format string where the error occurred
    range: Option<Range<usize>>,
}

#[cfg(feature = "markdown")]
impl StyledTextParseError {
    /// Byte range in the markdown format string where the error occurred
    pub fn range(&self) -> Option<Range<usize>> {
        self.range.clone()
    }

    fn new(kind: StyledTextParseErrorKind, range: Range<usize>) -> Self {
        Self { kind, range: Some(range) }
    }

    fn without_range(kind: StyledTextParseErrorKind) -> Self {
        Self { kind, range: None }
    }
}

#[cfg(feature = "markdown")]
impl PartialEq for StyledTextParseError {
    /// Compares only the error kind, ignoring the byte range.
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

#[cfg(feature = "markdown")]
#[derive(Debug, derive_more::Display, PartialEq)]
enum StyledTextParseErrorKind {
    /// Spans are unbalanced: stack already empty when popped
    #[display("Spans are unbalanced: stack already empty when popped")]
    Pop,
    /// Unterminated tag
    #[display("Unterminated tag")]
    UnterminatedTag,
    /// Paragraph not started
    #[display("Paragraph not started")]
    ParagraphNotStarted,
    /// Unsupported markdown syntax
    #[display("Markdown {_0} are not supported")]
    UnsupportedMarkdown(String),
    /// Unsupported html tag
    #[display("HTML tag <{_0}> is not supported")]
    UnsupportedHtmlTag(String),
    /// Unimplemented html attribute
    #[display("Unexpected {_0} attribute in html {_1}")]
    UnexpectedAttribute(String, String),
    /// Missing color attribute in html
    #[display("Missing color attribute in html {_0}")]
    MissingColor(String),
    /// Closing html tag doesn't match the opening tag
    #[display("Closing html tag doesn't match the opening tag. Expected {_0}, got {_1}")]
    ClosingTagMismatch(String, String),
    /// Argument index out of range
    #[display("Argument index {_0} out of range: {_1} arguments provided")]
    ArgumentOutOfRange(usize, usize),
    /// Format string placeholders count mismatch
    #[display("Format string contains {_0} placeholders, but {_1} arguments were provided")]
    PlaceholderCountMismatch(usize, usize),
    #[display("Interpolating multiple styled text paragraphs is not currently implemented")]
    MultiParagraphInterpolation,
    /// HTML closing tag overlaps with markdown formatting
    #[display("HTML tag {_0} overlaps with markdown formatting")]
    InterleavedStyles(String),
    /// Invalid color value
    #[display("Invalid color value '{_0}'")]
    InvalidColor(String),
}

#[cfg(feature = "markdown")]
/// If this is an `InvalidColor` error, return the color value string.
pub fn invalid_color_value(error: &StyledTextParseError) -> Option<&str> {
    match &error.kind {
        StyledTextParseErrorKind::InvalidColor(v) => Some(v),
        _ => None,
    }
}

#[cfg(feature = "markdown")]
pub fn paragraph_from_plain_text<I>(text: String) -> StyledTextParagraph<I> {
    StyledTextParagraph { text, ..Default::default() }
}

#[cfg(feature = "markdown")]
/// This is the character for private use that is used to make interpolation possible in markdown.
pub const MARKDOWN_INTERPOLATION_PLACEHOLDER: char = '\u{e541}';

/// The URL scheme of `src`, such as `https` or `data`.
///
/// A scheme is a letter followed by one or more letters, digits, `+`, `-` or `.`, then `:`.
/// A single letter is not a scheme, so `C:\x.png` is a path.
pub fn url_scheme(src: &str) -> Option<&str> {
    let (scheme, _) = src.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.len() > 1
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(scheme)
}

/// The bullets of unordered list items, by nesting level.
pub const LIST_BULLETS: [char; 3] = ['•', '◦', '▪'];

#[cfg(feature = "markdown")]
fn begin_paragraph<I>(
    indentation: u32,
    quote_depth: u8,
    list_item_type: Option<ListItemType>,
) -> StyledTextParagraph<I> {
    let mut text = String::with_capacity(indentation as usize * 4);
    for _ in 0..indentation {
        text.push_str("    ");
    }
    match list_item_type {
        Some(ListItemType::Unordered) => {
            text.push(LIST_BULLETS[indentation as usize % LIST_BULLETS.len()]);
            text.push(' ');
        }
        Some(ListItemType::Ordered(num)) => text.push_str(&alloc::format!("{}. ", num)),
        None => {}
    };
    StyledTextParagraph { text, quote_depth, ..Default::default() }
}

#[cfg(feature = "markdown")]
fn append_paragraph<I: Clone>(
    target: &mut StyledTextParagraph<I>,
    source: &StyledTextParagraph<I>,
) {
    let offset = target.text.len();
    target.text.push_str(&source.text);
    target.formatting.extend(source.formatting.iter().cloned().map(|mut f| {
        f.range.start += offset;
        f.range.end += offset;
        f
    }));
    let link_offset = target.links.len();
    target.links.extend(source.links.iter().cloned().map(|(mut range, link)| {
        range.start += offset;
        range.end += offset;
        (range, link)
    }));
    target.images.extend(source.images.iter().cloned().map(|mut image| {
        image.range.start += offset;
        image.range.end += offset;
        image.link = image.link.map(|link| link + link_offset);
        image
    }));
}

#[cfg(feature = "markdown")]
fn substitute<I: Clone, S: AsRef<[StyledTextParagraph<I>]>>(
    paragraph: &mut StyledTextParagraph<I>,
    string: &str,
    args: &[S],
    arg_index: &mut usize,
    errors: &mut Vec<StyledTextParseError>,
    event_range: &Range<usize>,
) {
    use StyledTextParseErrorKind as E;
    let mut pos = 0;
    while let Some(mut p) = string[pos..].find(MARKDOWN_INTERPOLATION_PLACEHOLDER) {
        p += pos;
        paragraph.text.push_str(&string[pos..p]);

        if let Some(arg) = args.get(*arg_index) {
            match arg.as_ref() {
                [source] => append_paragraph(paragraph, source),
                [] => {}
                [first, ..] => {
                    errors.push(StyledTextParseError::new(
                        E::MultiParagraphInterpolation,
                        event_range.clone(),
                    ));
                    append_paragraph(paragraph, first);
                }
            }
        } else {
            errors.push(StyledTextParseError::new(
                E::ArgumentOutOfRange(*arg_index, args.len()),
                event_range.clone(),
            ));
        }

        *arg_index += 1;

        p += MARKDOWN_INTERPOLATION_PLACEHOLDER.len_utf8();
        pos = p;
    }
    paragraph.text.push_str(&string[pos..]);
}

#[cfg(feature = "markdown")]
/// Adds the images that interpolation appended from `first_image` on to `link_images`.
/// An image that is already in a link keeps it.
fn record_link_images<I>(
    link_images: &mut Vec<(usize, usize)>,
    paragraph_index: usize,
    paragraph: &StyledTextParagraph<I>,
    first_image: usize,
) {
    let images = paragraph.images.iter().enumerate().skip(first_image);
    link_images.extend(
        images.filter(|(_, image)| image.link.is_none()).map(|(i, _)| (paragraph_index, i)),
    );
}

#[cfg(feature = "markdown")]
fn substitute_in_string<I, S: AsRef<[StyledTextParagraph<I>]>>(
    string: &str,
    args: &[S],
    arg_index: &mut usize,
    errors: &mut Vec<StyledTextParseError>,
    event_range: &Range<usize>,
) -> String {
    use StyledTextParseErrorKind as E;
    let mut result = String::with_capacity(string.len());
    let mut pos = 0;
    while let Some(mut p) = string[pos..].find(MARKDOWN_INTERPOLATION_PLACEHOLDER) {
        p += pos;
        result.push_str(&string[pos..p]);
        if let Some(arg) = args.get(*arg_index) {
            match arg.as_ref() {
                [arg_paragraph] => result.push_str(&arg_paragraph.text),
                [] => {}
                [first, ..] => {
                    errors.push(StyledTextParseError::new(
                        E::MultiParagraphInterpolation,
                        event_range.clone(),
                    ));
                    result.push_str(&first.text);
                }
            }
        } else {
            errors.push(StyledTextParseError::new(
                E::ArgumentOutOfRange(*arg_index, args.len()),
                event_range.clone(),
            ));
        }
        *arg_index += 1;
        p += MARKDOWN_INTERPOLATION_PLACEHOLDER.len_utf8();
        pos = p;
    }
    result.push_str(&string[pos..]);
    result
}

#[cfg(feature = "markdown")]
/// An open style: what it is, where it starts in the current paragraph, and the pieces of it
/// that earlier paragraphs already hold.
type OpenSpan = (Style, usize, Vec<(usize, Range<usize>)>);

#[cfg(feature = "markdown")]
fn count_placeholders(string: &str) -> usize {
    string.matches(MARKDOWN_INTERPOLATION_PLACEHOLDER).count()
}

#[cfg(feature = "markdown")]
/// An image whose alt text is being collected.
struct OpenImage {
    src: String,
    alt: String,
    /// The format string before this offset has taken its placeholders into `arg_index`
    counted_to: usize,
    /// Tags opened inside the alt text and not closed yet
    depth: usize,
}

#[cfg(feature = "markdown")]
fn push_span<I>(
    paragraph: &mut StyledTextParagraph<I>,
    range: Range<usize>,
    style: Style,
    url: Option<String>,
) {
    if let Some(url) = url {
        paragraph.links.push((range.clone(), url));
    }
    paragraph.formatting.push(FormattedSpan { range, style });
}

#[cfg(feature = "markdown")]
/// Ends the current paragraph and starts `new_paragraph`.
///
/// A style the paragraphs are inside of covers text in both of them, and a range only addresses
/// one paragraph's text, so every open style is cut in two here (#13548). The piece that starts
/// in `new_paragraph` starts after whatever indentation or bullet it already holds.
fn start_paragraph<I>(
    paragraphs: &mut Vec<StyledTextParagraph<I>>,
    current_paragraph: &mut Option<StyledTextParagraph<I>>,
    style_stack: &mut [OpenSpan],
    new_paragraph: StyledTextParagraph<I>,
) {
    let offset = new_paragraph.text.len();
    let Some(paragraph) = current_paragraph.replace(new_paragraph) else { return };
    let index = paragraphs.len();
    let end = paragraph.text.len();
    paragraphs.push(paragraph);
    for (_, start, pieces) in style_stack.iter_mut() {
        pieces.push((index, *start..end));
        *start = offset;
    }
}

#[cfg(feature = "markdown")]
/// Records the pieces an open style left in earlier paragraphs, and its last one in `paragraph`.
fn close_span<I>(
    paragraphs: &mut [StyledTextParagraph<I>],
    paragraph: &mut StyledTextParagraph<I>,
    pieces: Vec<(usize, Range<usize>)>,
    last: Range<usize>,
    style: Style,
    url: Option<String>,
) {
    // Each paragraph owns the text of its links, so every piece but the last needs a copy.
    for (index, range) in pieces {
        push_span(&mut paragraphs[index], range, style.clone(), url.clone());
    }
    push_span(paragraph, last, style, url);
}

#[cfg(feature = "markdown")]
fn get_or_create_paragraph<'a, I>(
    current_paragraph: &'a mut Option<StyledTextParagraph<I>>,
    quote_depth: u8,
    errors: &mut Vec<StyledTextParseError>,
    event_range: &Range<usize>,
) -> &'a mut StyledTextParagraph<I> {
    use StyledTextParseErrorKind as E;
    if current_paragraph.is_none() {
        errors.push(StyledTextParseError::new(E::ParagraphNotStarted, event_range.clone()));
        *current_paragraph = Some(StyledTextParagraph { quote_depth, ..Default::default() });
    }
    current_paragraph.as_mut().unwrap()
}

#[cfg(feature = "markdown")]
fn unsupported_tag_name(tag: &pulldown_cmark::Tag<'_>) -> String {
    use pulldown_cmark::Tag::*;
    match tag {
        Heading { .. } => "headings",
        CodeBlock(_) => "code blocks",
        Table(_) => "tables",
        HtmlBlock => "HTML blocks",
        FootnoteDefinition(_) => "footnotes",
        DefinitionList | DefinitionListTitle | DefinitionListDefinition => "definition lists",
        TableHead | TableRow | TableCell => "tables",
        MetadataBlock(_) => "metadata blocks",
        Superscript => "superscript",
        Subscript => "subscript",
        other => return alloc::format!("{:?}", other.to_end()),
    }
    .into()
}

#[cfg(feature = "markdown")]
fn unsupported_event_name(event: &pulldown_cmark::Event<'_>) -> String {
    use pulldown_cmark::Event::*;
    match event {
        Rule => "horizontal rules".into(),
        TaskListMarker(_) => "task lists".into(),
        FootnoteReference(_) => "footnote references".into(),
        InlineMath(_) | DisplayMath(_) => "math".into(),
        Html(text) => alloc::format!("HTML blocks ({})", text.trim()),
        _ => alloc::format!("{event:?}"),
    }
}

#[cfg(feature = "markdown")]
/// Parses `format_string` into paragraphs.
///
/// An image shows its alt text.
/// `load_image` is called once per image, in source order, with its index, its source
/// and its byte range in `format_string`.
pub fn parse_interpolated<I: Clone, S: AsRef<[StyledTextParagraph<I>]>>(
    format_string: &str,
    args: &[S],
    load_image: &mut dyn FnMut(usize, &str, Range<usize>) -> Option<I>,
) -> (Vec<StyledTextParagraph<I>>, Vec<StyledTextParseError>) {
    use StyledTextParseErrorKind as E;

    let parser = pulldown_cmark::Parser::new_ext(
        format_string,
        pulldown_cmark::Options::ENABLE_STRIKETHROUGH,
    );

    let mut list_state_stack: Vec<Option<u64>> = Vec::new();
    let mut style_stack: Vec<OpenSpan> = Vec::new();
    // pulldown-cmark reports an autolink inside a link as a link inside it.
    let mut open_urls = Vec::new();
    let mut arg_index = 0;
    let mut paragraphs = Vec::new();
    let mut errors = Vec::new();
    // Tracks skipped Start tags whose End events haven't been seen yet.
    // When an End event fails to pop the style stack and this is > 0,
    // we silently consume it instead of reporting a cascading Pop error.
    let mut skip_end_count: usize = 0;
    let mut interleaved_count: usize = 0;
    let mut quote_nesting: usize = 0;
    let mut after_item_marker = false;

    let mut image_count = 0;
    let mut open_image: Option<OpenImage> = None;
    // Images inside the open link, as (paragraph index, image index).
    let mut link_images: Vec<(usize, usize)> = Vec::new();
    let mut current_paragraph: Option<StyledTextParagraph<I>> = None;

    for (event, event_range) in parser.into_offset_iter() {
        let indentation = list_state_stack.len().saturating_sub(1) as _;
        let quote_depth = quote_nesting.min(u8::MAX.into()) as u8;
        let follows_item_marker = core::mem::take(&mut after_item_marker);

        if let Some(image) = &mut open_image {
            match event {
                pulldown_cmark::Event::Text(text) | pulldown_cmark::Event::Code(text) => {
                    if format_string[event_range.clone()]
                        .contains(MARKDOWN_INTERPOLATION_PLACEHOLDER)
                    {
                        arg_index +=
                            count_placeholders(&format_string[image.counted_to..event_range.start]);
                        image.counted_to = event_range.end;
                        image.alt.push_str(&substitute_in_string(
                            &text,
                            args,
                            &mut arg_index,
                            &mut errors,
                            &event_range,
                        ));
                    } else {
                        image.alt.push_str(&text);
                    }
                }
                pulldown_cmark::Event::SoftBreak | pulldown_cmark::Event::HardBreak => {
                    image.alt.push(' ');
                }
                pulldown_cmark::Event::Start(_) => image.depth += 1,
                pulldown_cmark::Event::End(_) if image.depth > 0 => image.depth -= 1,
                pulldown_cmark::Event::End(_) => {
                    let image = open_image.take().unwrap();
                    arg_index +=
                        count_placeholders(&format_string[image.counted_to..event_range.end]);
                    let src = image.src;
                    let paragraph = get_or_create_paragraph(
                        &mut current_paragraph,
                        quote_depth,
                        &mut errors,
                        &event_range,
                    );
                    let start = paragraph.text.len();
                    paragraph.text.push_str(&image.alt);
                    let range = start..paragraph.text.len();
                    let loaded = load_image(image_count, &src, event_range.clone());
                    image_count += 1;
                    if !open_urls.is_empty() {
                        link_images.push((paragraphs.len(), paragraph.images.len()));
                    }
                    paragraph.images.push(InlineImage { range, image: loaded, link: None });
                }
                _ => {}
            }
            continue;
        }

        match event {
            pulldown_cmark::Event::SoftBreak | pulldown_cmark::Event::HardBreak => {
                start_paragraph(
                    &mut paragraphs,
                    &mut current_paragraph,
                    &mut style_stack,
                    begin_paragraph(indentation, quote_depth, None),
                );
            }
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::List(_)) => {
                if list_state_stack.pop().is_none() {
                    errors.push(StyledTextParseError::new(E::Pop, event_range.clone()));
                }
            }
            pulldown_cmark::Event::End(
                pulldown_cmark::TagEnd::Paragraph | pulldown_cmark::TagEnd::Item,
            ) => {}
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::BlockQuote(_)) => {
                quote_nesting -= 1;
            }
            pulldown_cmark::Event::Start(tag) => {
                let style = match tag {
                    pulldown_cmark::Tag::Paragraph => {
                        // `- > q` keeps the bullet on the line of its quote.
                        if let Some(paragraph) = current_paragraph
                            .as_mut()
                            .filter(|p| follows_item_marker && quote_depth > p.quote_depth)
                        {
                            paragraph.quote_depth = quote_depth;
                            continue;
                        }
                        start_paragraph(
                            &mut paragraphs,
                            &mut current_paragraph,
                            &mut style_stack,
                            begin_paragraph(indentation, quote_depth, None),
                        );
                        continue;
                    }
                    pulldown_cmark::Tag::Item => {
                        let new_paragraph = begin_paragraph(
                            indentation,
                            quote_depth,
                            Some(match list_state_stack.last().copied() {
                                Some(Some(index)) => ListItemType::Ordered(index),
                                _ => ListItemType::Unordered,
                            }),
                        );
                        if let Some(state) = list_state_stack.last_mut() {
                            *state = state.map(|state| state + 1);
                        }
                        start_paragraph(
                            &mut paragraphs,
                            &mut current_paragraph,
                            &mut style_stack,
                            new_paragraph,
                        );
                        after_item_marker = true;
                        continue;
                    }
                    pulldown_cmark::Tag::List(index) => {
                        list_state_stack.push(index);
                        continue;
                    }
                    pulldown_cmark::Tag::Image { dest_url, .. } => {
                        open_image = Some(OpenImage {
                            src: dest_url.into_string(),
                            alt: String::new(),
                            depth: 0,
                            counted_to: event_range.start,
                        });
                        continue;
                    }
                    pulldown_cmark::Tag::Strong => Style::Strong,
                    pulldown_cmark::Tag::Emphasis => Style::Emphasis,
                    pulldown_cmark::Tag::Strikethrough => Style::Strikethrough,
                    pulldown_cmark::Tag::Link { dest_url, .. } => {
                        open_urls.push(dest_url);
                        Style::Link
                    }

                    pulldown_cmark::Tag::BlockQuote(_) => {
                        quote_nesting += 1;
                        after_item_marker = follows_item_marker;
                        continue;
                    }
                    pulldown_cmark::Tag::HtmlBlock => {
                        // Don't report an error here; the accompanying Html event
                        // provides a more descriptive message with the actual content
                        skip_end_count += 1;
                        continue;
                    }

                    ref unsupported => {
                        errors.push(StyledTextParseError::new(
                            E::UnsupportedMarkdown(unsupported_tag_name(unsupported)),
                            event_range.clone(),
                        ));
                        skip_end_count += 1;
                        continue;
                    }
                };

                let paragraph = get_or_create_paragraph(
                    &mut current_paragraph,
                    quote_depth,
                    &mut errors,
                    &event_range,
                );

                style_stack.push((style, paragraph.text.len(), Default::default()));
            }
            pulldown_cmark::Event::Text(text) => {
                let paragraph = get_or_create_paragraph(
                    &mut current_paragraph,
                    quote_depth,
                    &mut errors,
                    &event_range,
                );

                let first_image = paragraph.images.len();
                substitute(paragraph, &text, args, &mut arg_index, &mut errors, &event_range);
                if !open_urls.is_empty() {
                    record_link_images(&mut link_images, paragraphs.len(), paragraph, first_image);
                }
            }
            pulldown_cmark::Event::End(tag_end) => {
                let (style, start, pieces) = if let Some(value) = style_stack.pop() {
                    value
                } else if skip_end_count > 0 {
                    skip_end_count -= 1;
                    continue;
                } else {
                    errors.push(StyledTextParseError::new(E::Pop, event_range.clone()));
                    continue;
                };

                let link_ends = tag_end == pulldown_cmark::TagEnd::Link;
                let url = link_ends.then(|| open_urls.pop()).flatten().map(|url| {
                    if url.contains(MARKDOWN_INTERPOLATION_PLACEHOLDER) {
                        substitute_in_string(&url, args, &mut arg_index, &mut errors, &event_range)
                    } else {
                        url.into()
                    }
                });

                let paragraph = get_or_create_paragraph(
                    &mut current_paragraph,
                    quote_depth,
                    &mut errors,
                    &event_range,
                );
                let end = paragraph.text.len();
                let is_link = url.is_some();
                // The first paragraph that the span gets a link in.
                let linked_from = pieces.first().map_or(paragraphs.len(), |(index, _)| *index);

                close_span(&mut paragraphs, paragraph, pieces, start..end, style, url);
                // An autolink inside a link holds no image, so they're all for the outer link.
                if is_link && open_urls.is_empty() {
                    let current_index = paragraphs.len();
                    // With unclosed HTML in the link, the span that ends here starts after it.
                    for (index, image) in link_images.drain(..).filter(|(i, _)| *i >= linked_from) {
                        let paragraph = if index == current_index {
                            &mut *paragraph
                        } else {
                            &mut paragraphs[index]
                        };
                        // `close_span` pushed the link last.
                        paragraph.images[image].link = Some(paragraph.links.len() - 1);
                    }
                }
            }
            pulldown_cmark::Event::Code(text) => {
                let paragraph = get_or_create_paragraph(
                    &mut current_paragraph,
                    quote_depth,
                    &mut errors,
                    &event_range,
                );
                let start = paragraph.text.len();

                let first_image = paragraph.images.len();
                substitute(paragraph, &text, args, &mut arg_index, &mut errors, &event_range);
                if !open_urls.is_empty() {
                    record_link_images(&mut link_images, paragraphs.len(), paragraph, first_image);
                }
                push_span(paragraph, start..paragraph.text.len(), Style::Code, None);
            }
            pulldown_cmark::Event::InlineHtml(html) => {
                if html.starts_with("</") {
                    let (style, start, pieces) = if let Some(value) = style_stack.pop() {
                        value
                    } else if skip_end_count > 0 {
                        skip_end_count -= 1;
                        continue;
                    } else {
                        errors.push(StyledTextParseError::new(E::Pop, event_range.clone()));
                        continue;
                    };

                    let expected_tag = match &style {
                        Style::Color(_) => "</font>",
                        Style::Underline => "</u>",
                        _ => {
                            // The top of the stack is a markdown style, not
                            // the expected HTML style. Push it back and report
                            // an error instead of consuming it (issue #11563).
                            style_stack.push((style, start, pieces));
                            interleaved_count += 1;
                            errors.push(StyledTextParseError::new(
                                E::InterleavedStyles((&*html).into()),
                                event_range.clone(),
                            ));
                            continue;
                        }
                    };

                    if (&*html) != expected_tag {
                        errors.push(StyledTextParseError::new(
                            E::ClosingTagMismatch(expected_tag.into(), (&*html).into()),
                            event_range.clone(),
                        ));
                        // Still apply the style as best-effort
                    }

                    let paragraph = get_or_create_paragraph(
                        &mut current_paragraph,
                        quote_depth,
                        &mut errors,
                        &event_range,
                    );

                    let end = paragraph.text.len();
                    close_span(&mut paragraphs, paragraph, pieces, start..end, style, None);
                } else {
                    let mut expecting_color_attribute = false;
                    let mut push_skip = false;

                    // htmlparser offsets are relative to `html`; add event_range.start
                    // to get absolute format-string offsets
                    let base = event_range.start;

                    let errors_before = errors.len();

                    for token in htmlparser::Tokenizer::from(&*html) {
                        match token {
                            Ok(htmlparser::Token::ElementStart {
                                local: tag_type, span, ..
                            }) => match &*tag_type {
                                "u" => {
                                    let paragraph = get_or_create_paragraph(
                                        &mut current_paragraph,
                                        quote_depth,
                                        &mut errors,
                                        &event_range,
                                    );
                                    style_stack.push((
                                        Style::Underline,
                                        paragraph.text.len(),
                                        Default::default(),
                                    ));
                                }
                                "font" => {
                                    expecting_color_attribute = true;
                                }
                                _ => {
                                    let r = base + span.start()..base + span.end();
                                    errors.push(StyledTextParseError::new(
                                        E::UnsupportedHtmlTag((&*tag_type).into()),
                                        r,
                                    ));
                                    push_skip = true;
                                }
                            },
                            Ok(htmlparser::Token::Attribute {
                                local: key,
                                value: Some(value),
                                span,
                                ..
                            }) => match &*key {
                                "color" => {
                                    if !expecting_color_attribute {
                                        let r = base + span.start()..base + span.end();
                                        errors.push(StyledTextParseError::new(
                                            E::UnexpectedAttribute((&*key).into(), (&*html).into()),
                                            r,
                                        ));
                                        continue;
                                    }
                                    expecting_color_attribute = false;

                                    let color_str =
                                        if value.contains(MARKDOWN_INTERPOLATION_PLACEHOLDER) {
                                            Some(substitute_in_string(
                                                &value,
                                                args,
                                                &mut arg_index,
                                                &mut errors,
                                                &event_range,
                                            ))
                                        } else {
                                            None
                                        };
                                    let color_str = color_str.as_deref().unwrap_or(&*value);

                                    let color_value =
                                        crate::color_parsing::parse_color_literal(color_str)
                                            .or_else(|| {
                                                crate::color_parsing::named_colors()
                                                    .get(color_str)
                                                    .copied()
                                            });

                                    let value = color_value.unwrap_or_else(|| {
                                        let r = base + span.start()..base + span.end();
                                        errors.push(StyledTextParseError::new(
                                            E::InvalidColor(color_str.into()),
                                            r,
                                        ));
                                        // A dummy style so the closing </font> tag can pop
                                        // it without error
                                        0
                                    });
                                    let paragraph = get_or_create_paragraph(
                                        &mut current_paragraph,
                                        quote_depth,
                                        &mut errors,
                                        &event_range,
                                    );
                                    style_stack.push((
                                        Style::Color(value),
                                        paragraph.text.len(),
                                        Default::default(),
                                    ));
                                }
                                _ => {
                                    let r = base + span.start()..base + span.end();
                                    errors.push(StyledTextParseError::new(
                                        E::UnexpectedAttribute((&*key).into(), (&*html).into()),
                                        r,
                                    ));
                                }
                            },
                            Ok(htmlparser::Token::ElementEnd { .. }) => {}
                            _ => {
                                errors.push(StyledTextParseError::new(
                                    E::UnsupportedMarkdown(alloc::format!("{:?}", token)),
                                    event_range.clone(),
                                ));
                            }
                        }
                    }

                    if expecting_color_attribute {
                        // Only report MissingColor when no other errors were
                        // reported for this HTML fragment (avoids cascading diagnostics)
                        if errors.len() == errors_before {
                            errors.push(StyledTextParseError::new(
                                E::MissingColor((&*html).into()),
                                event_range.clone(),
                            ));
                        }
                        push_skip = true;
                    }

                    if push_skip {
                        skip_end_count += 1;
                    }
                }
            }
            pulldown_cmark::Event::Rule
            | pulldown_cmark::Event::TaskListMarker(_)
            | pulldown_cmark::Event::FootnoteReference(_)
            | pulldown_cmark::Event::InlineMath(_)
            | pulldown_cmark::Event::DisplayMath(_)
            | pulldown_cmark::Event::Html(_) => {
                errors.push(StyledTextParseError::new(
                    E::UnsupportedMarkdown(unsupported_event_name(&event)),
                    event_range,
                ));
            }
        }
    }

    if arg_index != args.len() {
        errors.push(StyledTextParseError::without_range(E::PlaceholderCountMismatch(
            arg_index,
            args.len(),
        )));
    }

    if style_stack.len() > interleaved_count {
        errors.push(StyledTextParseError::without_range(E::UnterminatedTag));
    }

    if let Some(paragraph) = current_paragraph.take() {
        paragraphs.push(paragraph);
    }

    (paragraphs, errors)
}

#[cfg(all(feature = "markdown", test))]
fn parse_text<S: AsRef<[StyledTextParagraph]>>(
    format_string: &str,
    args: &[S],
) -> (Vec<StyledTextParagraph>, Vec<StyledTextParseError>) {
    parse_interpolated(format_string, args, &mut |_, _, _| None)
}

#[cfg(all(feature = "markdown", test))]
fn assert_no_errors(
    result: (Vec<StyledTextParagraph>, Vec<StyledTextParseError>),
) -> Vec<StyledTextParagraph> {
    let (paragraphs, errors) = result;
    assert!(errors.is_empty(), "Unexpected errors: {errors:?}");
    paragraphs
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_style_across_line_break() {
    // A style that spans a line break becomes one span per paragraph. Before that, the offset
    // recorded in the paragraph before the break was applied to the one after it, which split a
    // multi-byte character and panicked the shaper (#13548).
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("Это **очень\nважно** для нас", &[])),
        [
            StyledTextParagraph {
                text: "Это очень".into(),
                formatting: alloc::vec![FormattedSpan { range: 7..17, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "важно для нас".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..10, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    // A hard break, and a span covering three paragraphs.
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("**a\\\nb\\\nc**", &[])),
        [
            StyledTextParagraph {
                text: "a".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "b".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "c".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    // The indentation and the bullet a list item starts with are not part of the span.
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("- a\n  - **x\n    y**", &[])),
        [
            StyledTextParagraph {
                text: "• a".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "    ◦ x".into(),
                formatting: alloc::vec![FormattedSpan { range: 8..9, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "    y".into(),
                formatting: alloc::vec![FormattedSpan { range: 4..5, style: Style::Strong }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    // An HTML style closes the same way.
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("<u>a\nb</u>", &[])),
        [
            StyledTextParagraph {
                text: "a".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Underline }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "b".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Underline }],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    // A link keeps its destination on every paragraph it covers.
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("[a\nb](http://x)", &[])),
        [
            StyledTextParagraph {
                text: "a".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Link }],
                links: alloc::vec![(0..1, "http://x".into())],
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "b".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Link }],
                links: alloc::vec![(0..1, "http://x".into())],
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_parsing() {
    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("hello *world*", &[])),
        [StyledTextParagraph {
            text: "hello world".into(),
            formatting: alloc::vec![FormattedSpan { range: 6..11, style: Style::Emphasis }],
            links: Vec::new(),
            quote_depth: 0,
            images: Vec::new(),
        }]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(
            "
- line 1
- line 2
            ",
            &[]
        )),
        [
            StyledTextParagraph {
                text: "• line 1".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "• line 2".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(
            "
1. a
2. b
4. c
        ",
            &[]
        )),
        [
            StyledTextParagraph {
                text: "1. a".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "2. b".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "3. c".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(
            "
Normal _italic_ **strong** ~~strikethrough~~ `code`
new *line*
",
            &[]
        )),
        [
            StyledTextParagraph {
                text: "Normal italic strong strikethrough code".into(),
                formatting: alloc::vec![
                    FormattedSpan { range: 7..13, style: Style::Emphasis },
                    FormattedSpan { range: 14..20, style: Style::Strong },
                    FormattedSpan { range: 21..34, style: Style::Strikethrough },
                    FormattedSpan { range: 35..39, style: Style::Code }
                ],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "new line".into(),
                formatting: alloc::vec![FormattedSpan { range: 4..8, style: Style::Emphasis },],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }
        ]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(
            "
- root
  - child
    - grandchild
      - great grandchild
",
            &[]
        )),
        [
            StyledTextParagraph {
                text: "• root".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "    ◦ child".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "        ▪ grandchild".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "            • great grandchild".into(),
                formatting: Vec::new(),
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            },
        ]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("hello [*world*](https://example.com)", &[])),
        [StyledTextParagraph {
            text: "hello world".into(),
            formatting: alloc::vec![
                FormattedSpan { range: 6..11, style: Style::Emphasis },
                FormattedSpan { range: 6..11, style: Style::Link }
            ],
            links: alloc::vec![(6..11, "https://example.com".into())],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("<u>hello world</u>", &[])),
        [StyledTextParagraph {
            text: "hello world".into(),
            formatting: alloc::vec![FormattedSpan { range: 0..11, style: Style::Underline },],
            links: Vec::new(),
            quote_depth: 0,
            images: Vec::new(),
        }]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(r#"<font color="blue">hello world</font>"#, &[])),
        [StyledTextParagraph {
            text: "hello world".into(),
            formatting: alloc::vec![FormattedSpan {
                range: 0..11,
                style: Style::Color(0xff_00_00_ff)
            },],
            links: Vec::new(),
            quote_depth: 0,
            images: Vec::new(),
        }]
    );

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>(r#"<u><font color="red">hello world</font></u>"#, &[])),
        [StyledTextParagraph {
            text: "hello world".into(),
            formatting: alloc::vec![
                FormattedSpan { range: 0..11, style: Style::Color(0xff_ff_00_00) },
                FormattedSpan { range: 0..11, style: Style::Underline },
            ],
            links: Vec::new(),
            quote_depth: 0,
            images: Vec::new(),
        }]
    );

    // Invalid color: text still renders, error is reported
    {
        let (paragraphs, errors) =
            parse_text::<&[_]>(r#"<u><font color="\#a">hello world</font></u>"#, &[]);
        assert_eq!(
            paragraphs,
            [StyledTextParagraph {
                text: "hello world".into(),
                formatting: alloc::vec![
                    FormattedSpan { range: 0..11, style: Style::Color(0) },
                    FormattedSpan { range: 0..11, style: Style::Underline },
                ],
                links: Vec::new(),
                quote_depth: 0,
                images: Vec::new(),
            }]
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].to_string(), r"Invalid color value '\#a'");
        assert!(errors[0].range().is_some());
    }
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_parsing_interpolated() {
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("Text: *{MARKDOWN_INTERPOLATION_PLACEHOLDER}*"),
            &[&[paragraph_from_plain_text("italic".into())]]
        )),
        [StyledTextParagraph {
            text: "Text: italic".into(),
            formatting: alloc::vec![FormattedSpan { range: 6..12, style: Style::Emphasis }],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("Escaped text: {MARKDOWN_INTERPOLATION_PLACEHOLDER}"),
            &[&[paragraph_from_plain_text("*bold*".into())]]
        )),
        [StyledTextParagraph {
            text: "Escaped text: *bold*".into(),
            formatting: alloc::vec![],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("Code block text: `{MARKDOWN_INTERPOLATION_PLACEHOLDER}`"),
            &[&[paragraph_from_plain_text("*bold*".into())]]
        )),
        [StyledTextParagraph {
            text: "Code block text: *bold*".into(),
            formatting: alloc::vec![FormattedSpan { range: 17..23, style: Style::Code }],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    assert_eq!(
        assert_no_errors(parse_text(
            &format!(
                "**{MARKDOWN_INTERPOLATION_PLACEHOLDER}** {MARKDOWN_INTERPOLATION_PLACEHOLDER}"
            ),
            &[
                alloc::vec![paragraph_from_plain_text("Hello".into())],
                parse_text::<&[_]>("*World*", &[]).0
            ]
        )),
        [StyledTextParagraph {
            text: "Hello World".into(),
            formatting: alloc::vec![
                FormattedSpan { range: 0..5, style: Style::Strong },
                FormattedSpan { range: 6..11, style: Style::Emphasis }
            ],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("<u>{MARKDOWN_INTERPOLATION_PLACEHOLDER}</u>"),
            &[parse_text::<&[_]>("*underline_and_italic*", &[]).0]
        )),
        [StyledTextParagraph {
            text: "underline_and_italic".into(),
            formatting: alloc::vec![
                FormattedSpan { range: 0..20, style: Style::Emphasis },
                FormattedSpan { range: 0..20, style: Style::Underline },
            ],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    // Empty paragraph list might be caused by a StyledText::default()
    assert_eq!(
        assert_no_errors(parse_text(&format!("{MARKDOWN_INTERPOLATION_PLACEHOLDER}"), &[[]])),
        [StyledTextParagraph {
            text: "".into(),
            formatting: alloc::vec![],
            links: alloc::vec![],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    // Interpolation in link URL
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("[Click here]({MARKDOWN_INTERPOLATION_PLACEHOLDER})"),
            &[&[paragraph_from_plain_text("https://example.com".into())]]
        )),
        [StyledTextParagraph {
            text: "Click here".into(),
            formatting: alloc::vec![FormattedSpan { range: 0..10, style: Style::Link }],
            links: alloc::vec![(0..10, "https://example.com".into())],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
    // Interpolation in link URL with surrounding text
    assert_eq!(
        assert_no_errors(parse_text(
            &format!("[link](https://{MARKDOWN_INTERPOLATION_PLACEHOLDER}/path) after"),
            &[&[paragraph_from_plain_text("example.com".into())]]
        )),
        [StyledTextParagraph {
            text: "link after".into(),
            formatting: alloc::vec![FormattedSpan { range: 0..4, style: Style::Link }],
            links: alloc::vec![(0..4, "https://example.com/path".into())],
            quote_depth: 0,
            images: Vec::new(),
        }]
    );
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_interleaved_html_and_emphasis() {
    // Issue #11563: interleaved HTML and markdown styles should not panic
    // but should report an error.
    let (_paragraphs, errors) = parse_text::<&[_]>("<u>*</u>*", &[]);
    assert!(errors.iter().any(|e| e.to_string().contains("overlaps with markdown")));

    let (_paragraphs, errors) = parse_text::<&[_]>("<u>*hello</u> world*", &[]);
    assert!(errors.iter().any(|e| e.to_string().contains("overlaps with markdown")));

    // Interleaved HTML-only styles
    let (_paragraphs, errors) = parse_text::<&[_]>(r#"<u><font color="red"></u></font>"#, &[]);
    assert!(
        errors.iter().any(|e| e.to_string().contains("Closing html tag")),
        "Expected ClosingTagMismatch, got: {errors:?}"
    );
}

#[cfg(feature = "markdown")]
#[test]
fn markdown_block_quotes() {
    fn texts_and_depths(markdown: &str) -> Vec<(String, u8)> {
        assert_no_errors(parse_text::<&[_]>(markdown, &[]))
            .into_iter()
            .map(|p| (p.text, p.quote_depth))
            .collect()
    }
    let expect = |markdown: &str, expected: &[(&str, u8)]| {
        let expected: Vec<_> = expected.iter().map(|(t, d)| (String::from(*t), *d)).collect();
        assert_eq!(texts_and_depths(markdown), expected, "for {markdown:?}");
    };

    expect("a", &[("a", 0)]);
    expect("> quote", &[("quote", 1)]);
    expect("> a\n>> b", &[("a", 1), ("b", 2)]);
    expect(">> a\n\nb", &[("a", 2), ("b", 0)]);
    expect("> a\n> b", &[("a", 1), ("b", 1)]);
    expect("> a\nb", &[("a", 1), ("b", 1)]);
    expect("> a  \n> b", &[("a", 1), ("b", 1)]);
    expect("> a\n>\n> b", &[("a", 1), ("b", 1)]);
    expect("> - a\n> - b", &[("• a", 1), ("• b", 1)]);
    expect("- a\n  > b", &[("• a", 0), ("b", 1)]);
    expect("- > q", &[("• q", 1)]);
    expect("- > > q", &[("• q", 2)]);
    expect("- a\n\n  > b", &[("• ", 0), ("a", 0), ("b", 1)]);

    let deep = alloc::format!("{} deep\n\nafter", ">".repeat(300));
    expect(&deep, &[("deep", u8::MAX), ("after", 0)]);

    assert_eq!(
        assert_no_errors(parse_text::<&[_]>("> **a\n> b**", &[])),
        [
            StyledTextParagraph {
                text: "a".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Strong }],
                links: alloc::vec![],
                quote_depth: 1,
                images: Vec::new(),
            },
            StyledTextParagraph {
                text: "b".into(),
                formatting: alloc::vec![FormattedSpan { range: 0..1, style: Style::Strong }],
                links: alloc::vec![],
                quote_depth: 1,
                images: Vec::new(),
            }
        ]
    );

    assert_eq!(
        assert_no_errors(parse_text(
            &format!("> {MARKDOWN_INTERPOLATION_PLACEHOLDER}"),
            &[&[paragraph_from_plain_text("*x*".into())]]
        )),
        [StyledTextParagraph {
            text: "*x*".into(),
            formatting: alloc::vec![],
            links: alloc::vec![],
            quote_depth: 1,
            images: Vec::new(),
        }]
    );

    let quoted = assert_no_errors(parse_text::<&[_]>("> x", &[]));
    assert_eq!(
        assert_no_errors(parse_text(&MARKDOWN_INTERPOLATION_PLACEHOLDER.to_string(), &[quoted]))[0]
            .quote_depth,
        0
    );

    let (_, errors) = parse_text::<&[_]>("<blockquote>x</blockquote>", &[]);
    assert!(
        errors.iter().any(|error| matches!(
            &error.kind,
            StyledTextParseErrorKind::UnsupportedMarkdown(name) if name == "HTML blocks (<blockquote>x</blockquote>)"
        )),
        "{errors:?}"
    );
}

#[test]
/// A scheme is a letter, then letters, digits, `+`, `-` or `.`, then a colon.
fn url_scheme_grammar() {
    assert_eq!(url_scheme("https://example.com/a.png"), Some("https"));
    assert_eq!(url_scheme("data:image/png;base64,AAAA"), Some("data"));
    assert_eq!(url_scheme("DATA:image/png"), Some("DATA"));
    assert_eq!(url_scheme("my:file.png"), Some("my"));
    assert_eq!(url_scheme("a+b-c.d1:x"), Some("a+b-c.d1"));
    // A single letter is a drive, not a scheme.
    assert_eq!(url_scheme(r"C:\x.png"), None);
    assert_eq!(url_scheme("c:/x.png"), None);
    assert_eq!(url_scheme("./my:file.png"), None);
    assert_eq!(url_scheme("dir/my:file.png"), None);
    assert_eq!(url_scheme("1ab:x"), None);
    assert_eq!(url_scheme("+ab:x"), None);
    assert_eq!(url_scheme("a_b:x"), None);
    assert_eq!(url_scheme(":x"), None);
    assert_eq!(url_scheme("file.png"), None);
    assert_eq!(url_scheme(""), None);
}

#[cfg(all(feature = "markdown", test))]
mod image_tests {
    use super::*;

    type Paragraph = StyledTextParagraph<usize>;

    /// Parses with a loader that returns the image index, and gives the sources it saw.
    fn parse_images(markdown: &str, args: &[&[Paragraph]]) -> (Vec<Paragraph>, Vec<String>) {
        let mut sources = Vec::new();
        let (paragraphs, errors) = parse_interpolated(markdown, args, &mut |index, src, _| {
            sources.push(src.into());
            Some(index)
        });
        assert!(errors.is_empty(), "Unexpected errors: {errors:?}");
        (paragraphs, sources)
    }

    fn image(range: Range<usize>, index: usize) -> InlineImage<usize> {
        InlineImage { range, image: Some(index), link: None }
    }

    fn linked_image(range: Range<usize>, index: usize, link: usize) -> InlineImage<usize> {
        InlineImage { link: Some(link), ..image(range, index) }
    }

    #[test]
    /// An image adds its alt text to the paragraph and records the range.
    fn image_alt_text_replaces_the_image() {
        let (paragraphs, sources) = parse_images("a ![alt](x.png) b", &[]);
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(paragraphs[0].text, "a alt b");
        assert_eq!(paragraphs[0].images, [image(2..5, 0)]);
        assert_eq!(sources, ["x.png"]);
    }

    #[test]
    /// The title of an image does not reach the text.
    fn image_title_is_ignored() {
        let (paragraphs, sources) = parse_images(r#"![alt](x.png "The title")"#, &[]);
        assert_eq!(paragraphs[0].text, "alt");
        assert_eq!(sources, ["x.png"]);
    }

    #[test]
    /// A reference-style image takes its source from the definition.
    fn reference_style_image() {
        let (paragraphs, sources) = parse_images("![alt][r]\n\n[r]: y.png", &[]);
        assert_eq!(paragraphs[0].text, "alt");
        assert_eq!(paragraphs[0].images, [image(0..3, 0)]);
        assert_eq!(sources, ["y.png"]);
    }

    #[test]
    /// An empty source and an empty alt text are not errors.
    fn image_with_empty_source_or_alt() {
        let (paragraphs, sources) = parse_images("![alt]()", &[]);
        assert_eq!(paragraphs[0].text, "alt");
        assert_eq!(sources, [""]);

        let (paragraphs, sources) = parse_images("a![](x.png)b", &[]);
        assert_eq!(paragraphs[0].text, "ab");
        assert_eq!(paragraphs[0].images, [image(1..1, 0)]);
        assert_eq!(sources, ["x.png"]);
    }

    #[test]
    /// The source goes to the loader as the parser gives it, without percent-decoding.
    fn image_destination_is_not_decoded() {
        let (_, sources) = parse_images("![a](<my file%20.png>)", &[]);
        assert_eq!(sources, ["my file%20.png"]);
    }

    #[test]
    /// Markup in the alt text is dropped, including a nested image.
    fn image_alt_is_plain_text() {
        let (paragraphs, sources) = parse_images("![a *b* **c** `d` ![e](f.png)](x.png)", &[]);
        assert_eq!(paragraphs[0].text, "a b c d e");
        assert!(paragraphs[0].formatting.is_empty());
        assert_eq!(paragraphs[0].images, [image(0..9, 0)]);
        assert_eq!(sources, ["x.png"]);
    }

    #[test]
    /// A line break in the alt text does not start a paragraph.
    fn line_break_in_image_alt_is_a_space() {
        let (paragraphs, _) = parse_images("![a\nb\\\nc](x.png)", &[]);
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(paragraphs[0].text, "a b c");
    }

    #[test]
    /// An interpolated alt text gives the plain text of its argument.
    fn image_alt_interpolation() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let plain = [paragraph_from_plain_text::<usize>("*hi*".into())];
        let (paragraphs, _) = parse_images(&format!("![x {placeholder} y](a.png)"), &[&plain]);
        assert_eq!(paragraphs[0].text, "x *hi* y");
        assert_eq!(paragraphs[0].images, [image(0..8, 0)]);

        // A styled argument gives its plain text, and an image in it gives its alt text.
        let (styled, _) = parse_images("**b** ![alt](z.png)", &[]);
        let (paragraphs, _) = parse_images(&format!("![{placeholder}](a.png)"), &[&styled]);
        assert_eq!(paragraphs[0].text, "b alt");

        // An empty argument gives an empty alt text.
        let (paragraphs, _) = parse_images(&format!("![{placeholder}](a.png)"), &[&[]]);
        assert_eq!(paragraphs[0].text, "");
    }

    #[test]
    /// An image in an interpolated argument keeps its range, shifted into the new text.
    fn interpolated_text_keeps_its_images() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let (inner, _) = parse_images("![z](q.png)", &[]);
        let (paragraphs, sources) = parse_images(&format!("ab {placeholder}"), &[&inner]);
        assert_eq!(paragraphs[0].text, "ab z");
        assert_eq!(paragraphs[0].images, [image(3..4, 0)]);
        assert!(sources.is_empty());
    }

    #[test]
    /// The loader gets each image once, in source order, across paragraphs.
    fn images_are_loaded_in_source_order() {
        let (paragraphs, sources) = parse_images("![a](1.png) ![b](2.png)\n\n![c](3.png)", &[]);
        assert_eq!(paragraphs.len(), 2);
        assert_eq!(paragraphs[0].text, "a b");
        assert_eq!(paragraphs[0].images, [image(0..1, 0), image(2..3, 1)]);
        assert_eq!(paragraphs[1].images, [image(0..1, 2)]);
        assert_eq!(sources, ["1.png", "2.png", "3.png"]);
    }

    #[test]
    /// An image that does not load still shows its alt text.
    fn failed_load_keeps_the_alt_text() {
        let (paragraphs, errors) =
            parse_interpolated::<usize, &[Paragraph]>("![alt](x.png)", &[], &mut |_, _, _| None);
        assert!(errors.is_empty());
        assert_eq!(paragraphs[0].text, "alt");
        assert_eq!(paragraphs[0].images, [InlineImage { range: 0..3, image: None, link: None }]);
    }

    #[test]
    /// The alt text takes the links and styles that surround the image.
    fn image_takes_the_surrounding_styles() {
        let (paragraphs, _) = parse_images("[**![a](x.png)**](http://l)", &[]);
        let paragraph = &paragraphs[0];
        assert_eq!(paragraph.text, "a");
        assert_eq!(paragraph.images, [linked_image(0..1, 0, 0)]);
        assert_eq!(paragraph.links, [(0..1, "http://l".into())]);
        assert!(
            paragraph.formatting.contains(&FormattedSpan { range: 0..1, style: Style::Strong })
        );
        assert!(paragraph.formatting.contains(&FormattedSpan { range: 0..1, style: Style::Link }));

        let (paragraphs, _) = parse_images("~~s ![a](x.png)~~ <u>![b](y.png)</u>", &[]);
        let paragraph = &paragraphs[0];
        assert_eq!(paragraph.text, "s a b");
        assert!(
            paragraph
                .formatting
                .contains(&FormattedSpan { range: 0..3, style: Style::Strikethrough })
        );
        assert!(
            paragraph.formatting.contains(&FormattedSpan { range: 4..5, style: Style::Underline })
        );

        let (paragraphs, _) = parse_images(r#"<font color="red">![a](x.png)</font>"#, &[]);
        assert_eq!(paragraphs[0].formatting.len(), 1);
        assert_eq!(paragraphs[0].formatting[0].range, 0..1);
        assert!(matches!(paragraphs[0].formatting[0].style, Style::Color(_)));
    }

    #[test]
    /// An image records the link around it, which its range can't tell for an empty alt text.
    fn image_records_its_link() {
        let (paragraphs, _) = parse_images("[![](x.png)](u)", &[]);
        assert_eq!(paragraphs[0].images, [linked_image(0..0, 0, 0)]);
        assert_eq!(paragraphs[0].links, [(0..0, "u".into())]);

        let (paragraphs, _) = parse_images("[a](v) x [see ![](x.png)](u) y", &[]);
        assert_eq!(paragraphs[0].images, [linked_image(8..8, 0, 1)]);

        // Beside a link, the ranges are the same as inside it.
        let (paragraphs, _) = parse_images("x ![](x.png)[a](u)![](y.png) y", &[]);
        assert_eq!(paragraphs[0].images, [image(2..2, 0), image(3..3, 1)]);

        // Each paragraph of a link has its own copy of it.
        let (paragraphs, _) = parse_images("[a](v) [![](1.png)\nb ![](2.png)](u)", &[]);
        assert_eq!(paragraphs[0].images, [linked_image(2..2, 0, 1)]);
        assert_eq!(paragraphs[1].images, [linked_image(2..2, 1, 0)]);
    }

    /// An image beside an autolink in a link belongs to the outer link, before and after it.
    #[test]
    fn images_beside_an_autolink() {
        for (markdown, ranges) in [
            ("[![](x.png) <http://h>](u)", &[0..0][..]),
            ("[![a](x.png) <a@b.cd>](u)", &[0..1][..]),
            ("[![](x.png)<http://h>![](y.png) after](u)", &[0..0, 8..8][..]),
            ("[<http://h> ![a](y.png)](u)", &[9..10][..]),
        ] {
            let (paragraphs, _) = parse_images(markdown, &[]);
            let paragraph = &paragraphs[0];
            let images: Vec<_> = paragraph.images.iter().map(|i| i.range.clone()).collect();
            assert_eq!(images, ranges, "{markdown}");
            for image in &paragraph.images {
                assert_eq!(paragraph.links[image.link.unwrap()].1, "u", "{markdown}");
            }
        }
    }

    #[test]
    /// An image of an interpolated argument takes the link around the placeholder,
    /// and keeps its own link otherwise.
    fn interpolated_image_links() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let (plain, _) = parse_images("![](q.png)", &[]);
        let (linked, _) = parse_images("[![](q.png)](in)", &[]);

        let (paragraphs, _) = parse_images(&format!("[{placeholder}](out)"), &[&plain]);
        assert_eq!(paragraphs[0].images, [linked_image(0..0, 0, 0)]);

        let (paragraphs, _) = parse_images(&format!("[a](v) {placeholder}"), &[&linked]);
        assert_eq!(paragraphs[0].images, [linked_image(2..2, 0, 1)]);
        assert_eq!(paragraphs[0].links[1], (2..2, "in".into()));

        let (paragraphs, _) = parse_images(&format!("[`{placeholder}`](out)"), &[&plain]);
        assert_eq!(paragraphs[0].images, [linked_image(0..0, 0, 0)]);
    }

    /// No link leaves an image without the paragraph's own link to point to.
    #[test]
    fn linked_images_point_into_their_paragraph() {
        for markdown in [
            "[![](x.png)\n**b**](u)",
            "[![](x.png)\n<u>b](u)",
            "[![](x.png)\n<u>b</u>](u)",
            "> [![](x.png)\n> b](u)",
            "- [![](x.png)\n  b](u)\n- ![](y.png)",
            "[](u)![](x.png)",
            "[![](x.png)]()",
        ] {
            // Some of these are errors, and none may panic.
            let (paragraphs, _) =
                parse_interpolated::<usize, &[Paragraph]>(markdown, &[], &mut |index, _, _| {
                    Some(index)
                });
            for paragraph in &paragraphs {
                for image in &paragraph.images {
                    assert!(image.link.is_none_or(|l| l < paragraph.links.len()), "{markdown}");
                }
            }
        }
        let (paragraphs, _) = parse_images("[![](x.png)\n**b**](u)", &[]);
        assert_eq!(paragraphs[0].images, [linked_image(0..0, 0, 0)]);
    }

    #[test]
    /// An image in a quote or a list keeps its paragraph context.
    fn image_in_quote_and_list() {
        let (paragraphs, _) = parse_images("> ![a](x.png)", &[]);
        assert_eq!(paragraphs[0].quote_depth, 1);
        assert_eq!(paragraphs[0].images, [image(0..1, 0)]);

        let (paragraphs, _) = parse_images("- ![a](x.png)", &[]);
        assert_eq!(paragraphs[0].text, "• a");
        assert_eq!(paragraphs[0].images, [image(4..5, 0)]);
    }

    #[test]
    /// Inline HTML images are still an error.
    fn html_images_stay_unsupported() {
        let (_, errors) = parse_interpolated::<usize, &[Paragraph]>(
            r#"a <img src="x.png">"#,
            &[],
            &mut |_, _, _| None,
        );
        assert_eq!(errors[0].to_string(), "HTML tag <img> is not supported");
    }

    /// A placeholder that the parser drops still takes its argument, so the text after it keeps its own.
    #[test]
    fn dropped_placeholders_take_their_arguments() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let arg = |text: &str| alloc::vec![paragraph_from_plain_text::<usize>(text.into())];
        let (title, after, extra) = (arg("title"), arg("after"), arg("extra"));
        let text =
            |markdown: &str, args: &[&[Paragraph]]| parse_images(markdown, args).0[0].text.clone();

        // The title is dropped.
        let format = format!(r#"![a](x.png "{placeholder}") {placeholder}"#);
        assert_eq!(text(&format, &[&title, &after]), "a after");

        // A link URL and a nested image source in the alt text are dropped.
        let format = format!("![a [b]({placeholder}) c](x.png) {placeholder}");
        assert_eq!(text(&format, &[&extra, &after]), "a b c after");
        let format = format!("![a ![b]({placeholder})](x.png) {placeholder}");
        assert_eq!(text(&format, &[&extra, &after]), "a b after");

        // Inline HTML in the alt text is dropped.
        let format = format!(r#"![a <u class="{placeholder}">b</u>](x.png) {placeholder}"#);
        assert_eq!(text(&format, &[&extra, &after]), "a b after");

        // The alt text takes its own arguments around a dropped one.
        let format = format!(
            "![{placeholder} [l]({placeholder}) {placeholder}]({placeholder}) {placeholder}"
        );
        let (a1, a2, a3, a4, a5) = (arg("A"), arg("-"), arg("B"), arg("s.png"), arg("after"));
        let (paragraphs, sources) = parse_images(&format, &[&a1, &a2, &a3, &a4, &a5]);
        assert_eq!(paragraphs[0].text, "A l B after");
        assert_eq!(sources, [placeholder.to_string()]);
    }

    /// Text, links and errors of `markdown`, with the sources of its images.
    fn parse_all(
        markdown: &str,
        args: &[&[Paragraph]],
    ) -> (String, Vec<(Range<usize>, String)>, Vec<String>, Vec<String>) {
        let mut sources = Vec::new();
        let (paragraphs, errors) = parse_interpolated(markdown, args, &mut |index, src, _| {
            sources.push(String::from(src));
            Some(index)
        });
        let text = paragraphs.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join("|");
        let links = paragraphs.iter().flat_map(|p| p.links.clone()).collect();
        (text, links, errors.iter().map(|e| e.to_string()).collect(), sources)
    }

    /// An entity that decodes to the placeholder character is plain text: it takes no argument and gives no error.
    #[test]
    fn placeholder_entity_in_image_is_plain_text() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let entity = "&#xE541;";
        let arg = [paragraph_from_plain_text::<usize>("z".into())];

        for markdown in
            [format!("![a]({entity})"), format!(r#"![a](x "{entity}")"#), format!("![{entity}](x)")]
        {
            let (text, _, errors, _) = parse_all(&markdown, &[]);
            assert!(errors.is_empty(), "{markdown}: {errors:?}");
            assert_eq!(
                text,
                if markdown.starts_with("![&") { placeholder.to_string() } else { "a".into() }
            );

            let (text, _, errors, _) = parse_all(&format!("{placeholder} {markdown}"), &[&arg]);
            assert!(errors.is_empty(), "{markdown}: {errors:?}");
            assert_eq!(
                text,
                if markdown.starts_with("![&") { format!("z {placeholder}") } else { "z a".into() }
            );
        }
    }

    /// An image does not change the arguments of the links and the text around it.
    #[test]
    fn image_keeps_the_arguments_of_links_and_text() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let arg = |text: &str| alloc::vec![paragraph_from_plain_text::<usize>(text.into())];
        let (one, two) = (arg("one"), arg("two"));
        let image = "![](x.png)";
        let cases: [(String, &[&[Paragraph]]); 4] = [
            (format!("[r]: {placeholder}\n\n{image}[l][r]"), &[&one]),
            (format!("[l][r]{image} {placeholder}\n\n[r]: {placeholder}"), &[&one, &two]),
            (format!("[l][r]{image}\n\n[r]: {placeholder}"), &[&one]),
            (format!("[l]({placeholder}){image} {placeholder}"), &[&one, &two]),
        ];
        for (markdown, args) in cases {
            let (text, links, errors, _) = parse_all(&markdown, args);
            let (expected_text, expected_links, expected_errors, _) =
                parse_all(&markdown.replace(image, ""), args);
            assert_eq!(text, expected_text, "{markdown}");
            assert_eq!(links, expected_links, "{markdown}");
            assert_eq!(errors, expected_errors, "{markdown}");
        }
    }

    /// A link covers all its content, also past the styles and images inside it.
    #[test]
    fn link_covers_its_styled_content() {
        let link = |range| (range, String::from("u"));
        for (markdown, text, links) in [
            ("[**a** b](u)", "a b", alloc::vec![link(0..3)]),
            ("[a *b* ~~c~~ `d` e](u) f", "a b c d e f", alloc::vec![link(0..9)]),
            ("[<u>a</u> b](u)", "a b", alloc::vec![link(0..3)]),
            ("[**x** ![a](y.png)](u)", "x a", alloc::vec![link(0..3)]),
            ("[![a](x.png) **b**](u)", "a b", alloc::vec![link(0..3)]),
            ("[![](x.png)\n**b**](u)", "|b", alloc::vec![link(0..0), link(0..1)]),
            ("[**a**\nb](u)", "a|b", alloc::vec![link(0..1), link(0..1)]),
            ("> [**a**\n> b](u)", "a|b", alloc::vec![link(0..1), link(0..1)]),
            ("- [**a**\n  b](u)\n- c", "• a|b|• c", alloc::vec![link(4..5), link(0..1)]),
            ("[](u)a", "a", alloc::vec![link(0..0)]),
            ("[**a** b]()", "a b", alloc::vec![(0..3, String::new())]),
        ] {
            let (actual_text, actual_links, errors, _) = parse_all(markdown, &[]);
            assert!(errors.is_empty(), "{markdown}: {errors:?}");
            assert_eq!(actual_text, text, "{markdown}");
            assert_eq!(actual_links, links, "{markdown}");
        }
    }

    /// An autolink inside a link opens its own target, and the rest of the link the outer one.
    /// The autolink comes first, so that it wins a click on it.
    #[test]
    fn autolink_inside_a_link() {
        let link = |range, url: &str| (range, String::from(url));
        for (markdown, links) in [
            ("[**a** <http://h>](u)", [link(2..10, "http://h"), link(0..10, "u")]),
            ("[<http://h> **a**](u)", [link(0..8, "http://h"), link(0..10, "u")]),
            ("[![](x.png) <http://h>](u)", [link(1..9, "http://h"), link(0..9, "u")]),
            ("[![a](x.png) <a@b.cd>](u)", [link(2..8, "a@b.cd"), link(0..8, "u")]),
        ] {
            let (_, actual, errors, _) = parse_all(markdown, &[]);
            assert!(errors.is_empty(), "{markdown}: {errors:?}");
            assert_eq!(actual, links, "{markdown}");
        }
    }

    /// The arguments of a styled link text and of its target keep their source order.
    #[test]
    fn styled_link_takes_its_arguments_in_order() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let arg = |text: &str| alloc::vec![paragraph_from_plain_text::<usize>(text.into())];
        let (a, b, url) = (arg("A"), arg("B"), arg("url"));
        let markdown = format!("[**{placeholder}** {placeholder}]({placeholder})");
        let (text, links, errors, _) = parse_all(&markdown, &[&a, &b, &url]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(text, "A B");
        assert_eq!(links, [(0..3, String::from("url"))]);

        // An autolink with a placeholder takes one for its text and one for its target.
        let markdown = format!("[{placeholder} <http://{placeholder}>]({placeholder})");
        let (inner, target) = (arg("inner"), arg("target"));
        let (_, links, errors, _) = parse_all(&markdown, &[&a, &b, &inner, &target]);
        assert!(errors.is_empty(), "{errors:?}");
        let urls: Vec<_> = links.iter().map(|(_, url)| url.as_str()).collect();
        assert_eq!(urls, ["http://inner", "target"]);
    }

    /// A placeholder in an inline source goes to the loader as it is, and the text after the image takes the next argument.
    #[test]
    fn placeholder_in_image_source_and_text() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let src = [paragraph_from_plain_text::<usize>("a.png".into())];
        let after = [paragraph_from_plain_text::<usize>("after".into())];
        let (paragraphs, sources) =
            parse_images(&format!("![alt]({placeholder}) {placeholder}"), &[&src, &after]);
        assert_eq!(paragraphs[0].text, "alt after");
        assert_eq!(sources, [placeholder.to_string()]);
    }
    /// A real placeholder next to an entity that decodes to one takes an argument, and the entity does not.
    #[test]
    fn placeholder_beside_placeholder_entity_in_alt() {
        let placeholder = MARKDOWN_INTERPOLATION_PLACEHOLDER;
        let arg = |text: &str| alloc::vec![paragraph_from_plain_text::<usize>(text.into())];
        let (one, two) = (arg("one"), arg("two"));
        let (text, _, errors, _) =
            parse_all(&format!("![{placeholder}&#xE541;](x) {placeholder}"), &[&one, &two]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(text, format!("one{placeholder} two"));
    }

    /// The range of an image reaches the loader, where the compiler reports on it.
    #[test]
    fn loader_gets_the_image_range() {
        let markdown = "a ![b ![c](nested.png)](d.png \"t\")\n\n> ![e][ref]\n\n[ref]: f.png";
        let mut images = Vec::new();
        parse_interpolated::<(), &[StyledTextParagraph]>(markdown, &[], &mut |_, _, range| {
            images.push(&markdown[range]);
            None
        });
        assert_eq!(images, ["![b ![c](nested.png)](d.png \"t\")", "![e][ref]"]);
    }
}
