// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore bidi catend cdefghijk fffc seea

use super::shaping::{
    content_widths_builder, create_text_paragraphs, paragraph_content_widths, paragraph_ranges,
};
use super::*;

fn paragraphs(text: &str) -> Vec<&str> {
    paragraph_ranges(text).map(|r| &text[r]).collect()
}

fn layout_text_with_options(text: &str, options: LayoutOptions) -> Layout {
    layout_text_with_builder(text, super::shaping::plain_builder_for_tests(), options)
}

// Don't load system fonts: that goes through fontconfig FFI, which Miri
// can't execute. Use the bundled Inter font instead.
pub(super) fn test_font_context() -> FontContext {
    let mut font_ctx = parley::FontContext {
        collection: fontique::Collection::new(fontique::CollectionOptions {
            system_fonts: false,
            ..Default::default()
        }),
        source_cache: Default::default(),
    };
    let data = include_bytes!("../../../common/sharedfontique/Inter-VariableFont.ttf");
    let families = font_ctx.collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
    font_ctx.collection.set_generic_families(
        fontique::GenericFamily::SansSerif,
        families.iter().map(|(id, _)| *id),
    );
    FontContext::new(font_ctx)
}

fn layout_text_with_builder(
    text: &str,
    builder: super::shaping::LayoutWithoutLineBreaksBuilder,
    options: LayoutOptions,
) -> Layout {
    layout_text_in_context(&mut test_font_context(), text, &builder, options)
}

fn plain_source(
    text: &str,
    builder: &super::shaping::LayoutWithoutLineBreaksBuilder,
) -> TextSource {
    TextSource::new(PlainOrStyledText::Plain(text.into()), builder.clone(), Color::default())
}

fn markdown_source(
    markdown: &str,
    builder: &super::shaping::LayoutWithoutLineBreaksBuilder,
) -> TextSource {
    let text = crate::styled_text::StyledText::from_markdown(markdown).unwrap();
    TextSource::new(PlainOrStyledText::Styled(text), builder.clone(), Color::default())
}

fn layout_text_in_context(
    font_ctx: &mut FontContext,
    text: &str,
    builder: &super::shaping::LayoutWithoutLineBreaksBuilder,
    options: LayoutOptions,
) -> Layout {
    let source = plain_source(text, builder);
    let paragraphs = create_text_paragraphs(&source, font_ctx, None);
    layout(builder, font_ctx, paragraphs, ScaleFactor::new(1.0), options, None)
}

fn layout_text(text: &str) -> Layout {
    layout_text_with_options(text, LayoutOptions::default())
}

fn visual_line_count(text: &str) -> usize {
    layout_text(text).paragraphs.iter().map(|p| p.layout.lines().len()).sum()
}

#[test]
fn styled_text_across_a_line_break_shapes() {
    // The shaper slices the text with the spans it is given, so a span that starts inside a
    // character panics there (#13548). The style opens at byte 5 of the first paragraph, which
    // in the second one falls inside its third character.
    let source = markdown_source(
        "\u{44f}\u{44f} **a\n\u{44f}\u{44f}\u{44f}**",
        &super::shaping::plain_builder_for_tests(),
    );
    let paragraphs = create_text_paragraphs(&source, &mut test_font_context(), None);
    assert_eq!(paragraphs.len(), 2);
}

#[test]
fn bidi_selection_spans_are_ascending_in_x() {
    // The segment walk in `draw_glyph_run_with_selection` steps through a line's spans left to
    // right, so they have to arrive ascending in x. A bidi line is where that could plausibly
    // break: a logically contiguous selection reaching into an RTL run maps to several
    // disjoint visual rects, and the second one can be the *leftmost* on screen.
    let text = "abc\u{5d0}\u{5d1}\u{5d2}def";
    let layout = layout_text(text);
    let mut saw_line_with_several_spans = false;
    for start in [0, 2, 3, 4] {
        for end in [4, 6, 8, text.len()] {
            if start >= end {
                continue;
            }
            let spans = layout.selection_geometry(
                start..end,
                &(PhysicalLength::new(f32::NEG_INFINITY)..PhysicalLength::new(f32::INFINITY)),
                f32::round,
            );
            saw_line_with_several_spans |= spans.0.len() > 1;
            for [left, right] in spans.0.array_windows() {
                if (left.paragraph, left.line) != (right.paragraph, right.line) {
                    continue;
                }
                assert!(
                    left.x().start <= right.x().start,
                    "spans of {start}..{end} are out of order: {:?} before {:?}",
                    left.x(),
                    right.x()
                );
            }
        }
    }
    // Otherwise the ranges above stopped producing a split line and this proves nothing.
    assert!(saw_line_with_several_spans, "expected a bidi selection to split into spans");
}

#[test]
fn test_text_line_height_matches_shaped_single_line() {
    for (pixel_size, line_height_factor) in [(12.0, None), (25.5, None), (12.0, Some(1.5))] {
        let font_request =
            FontRequest { pixel_size: Some(LogicalLength::new(pixel_size)), ..Default::default() };
        let builder = super::shaping::LayoutWithoutLineBreaksBuilder::new(
            Some(font_request.clone()),
            line_height_factor,
            TextWrap::NoWrap,
            None,
            ScaleFactor::new(1.0),
        );
        let shaped = layout_text_with_builder("Hello world", builder, LayoutOptions::default());
        let fast =
            text_line_height(&mut test_font_context(), &font_request, line_height_factor).unwrap();
        assert!(
            (shaped.height.get() - fast.get()).abs() < 0.01,
            "shaped {} != estimated {} (size {pixel_size}, factor {line_height_factor:?})",
            shaped.height.get(),
            fast.get(),
        );
    }
}

#[test]
fn test_crlf_line_count() {
    assert_eq!(visual_line_count("hello\r\nworld"), visual_line_count("hello\nworld"));
    assert_eq!(visual_line_count("hello\r\nworld"), 2);
}

#[test]
fn test_cursor_between_cr_and_lf() {
    // The cursor can land between the '\r' and the '\n' (e.g. moving left from the start of
    // the next line); it draws at the end of the preceding paragraph, like on the '\r'.
    let layout = layout_text("hello\r\nworld");
    let cursor_width = PhysicalLength::new(1.0);
    let downstream = crate::items::TextCursorAffinity::NextCharacter;
    assert_eq!(
        layout.cursor_rect_for_byte_offset(6, downstream, cursor_width),
        layout.cursor_rect_for_byte_offset(5, downstream, cursor_width)
    );
    assert_ne!(
        layout.cursor_rect_for_byte_offset(6, downstream, cursor_width),
        layout.cursor_rect_for_byte_offset(0, downstream, cursor_width)
    );
}

#[test]
fn test_cursor_affinity_at_soft_line_break() {
    use crate::items::TextCursorAffinity;

    // Wraps before "wrapping", whose offset is both the end of line 1 and the start of line 2.
    let text = "When the amount of lines - due to wrapping and number of paragraphs";
    let layout = layout_text_with_builder(
        text,
        super::shaping::wrap_builder_for_tests(),
        LayoutOptions { max_width: Some(LogicalLength::new(200.)), ..Default::default() },
    );
    let break_offset = text.find("wrapping").unwrap();
    let line_of = |y: f32| {
        (y / layout.paragraphs[0].layout.lines().next().unwrap().metrics().line_height) as i32
    };

    // Hit-testing past the end of line 1 reports the break offset, upstream.
    let (offset, affinity) = layout.byte_offset_from_point(PhysicalPoint::new(1000., 1.));
    assert_eq!(offset, break_offset);
    assert_eq!(affinity, TextCursorAffinity::PreviousCharacter);

    // The two affinities of that offset resolve to its two visual positions.
    let cursor_width = PhysicalLength::new(1.0);
    let upstream = layout.cursor_rect_for_byte_offset(
        break_offset,
        TextCursorAffinity::PreviousCharacter,
        cursor_width,
    );
    let downstream = layout.cursor_rect_for_byte_offset(
        break_offset,
        TextCursorAffinity::NextCharacter,
        cursor_width,
    );
    assert_eq!(line_of(upstream.origin.y), 0);
    assert_eq!(line_of(downstream.origin.y), 1);
    assert!(upstream.origin.x > downstream.origin.x);
}

#[test]
fn test_paragraph_ranges() {
    assert_eq!(paragraphs(""), [""]);
    assert_eq!(paragraphs("hello"), ["hello"]);
    assert_eq!(paragraphs("hello\nworld"), ["hello", "world"]);
    assert_eq!(paragraphs("hello\n"), ["hello", ""]);
    assert_eq!(paragraphs("\n\n"), ["", "", ""]);
}

#[test]
fn test_paragraph_ranges_crlf() {
    assert_eq!(paragraphs("hello\r\nworld"), ["hello", "world"]);
    assert_eq!(paragraphs("hello\r\n"), ["hello", ""]);
    assert_eq!(paragraphs("\r\n\r\n"), ["", "", ""]);
    assert_eq!(paragraphs("a\r\n\nb"), ["a", "", "b"]);
    // A lone CR stays in the paragraph; parley breaks the line there.
    assert_eq!(paragraphs("hello\rworld"), ["hello\rworld"]);
}

fn layout_with_max_lines(text: &str, max_lines: usize) -> Layout {
    layout_text_with_options(
        text,
        LayoutOptions { max_lines: Some(max_lines), ..LayoutOptions::default() },
    )
}

#[test]
fn test_max_lines_cut_across_paragraphs() {
    // Three paragraphs with one line each; the limit lands on the paragraph boundary.
    let layout = layout_with_max_lines("a\nb\nc", 2);
    assert_eq!(layout.line_limit_cut, Some((1, 0)));
    assert_eq!(layout.visible_paragraphs().len(), 2);

    // Empty paragraphs still synthesize a line that counts towards the limit.
    let layout = layout_with_max_lines("a\n\nb", 2);
    assert_eq!(layout.line_limit_cut, Some((1, 0)));
}

#[test]
fn test_max_lines_cut_within_paragraph() {
    // A lone CR breaks lines within a single paragraph, so the limit lands mid-paragraph.
    let layout = layout_with_max_lines("a\rb\rc", 2);
    assert_eq!(layout.line_limit_cut, Some((0, 1)));
    assert_eq!(layout.visible_paragraphs().len(), 1);
}

#[test]
fn test_max_lines_no_cut_when_all_lines_fit() {
    // The limit only cuts when lines are actually dropped, and layout results (notably the
    // height) are unchanged when it doesn't.
    let unlimited = layout_text("a\nb\nc");
    for max_lines in [3, 4] {
        let layout = layout_with_max_lines("a\nb\nc", max_lines);
        assert_eq!(layout.line_limit_cut, None);
        assert_eq!(layout.visible_paragraphs().len(), 3);
        assert_eq!(layout.height, unlimited.height);
    }
}

#[test]
fn test_max_lines_caps_preferred_width() {
    // The cut lands mid-paragraph (a lone CR breaks lines within one paragraph); the
    // dropped, longer line must not count towards the preferred width, so the layout is
    // exactly as wide as the kept line alone.
    let limited = layout_with_max_lines("ab\rlonger", 1);
    assert_eq!(limited.line_limit_cut, Some((0, 0)));
    assert!(limited.max_width < layout_text("ab\rlonger").max_width);
    assert_eq!(limited.max_width, layout_text("ab").max_width);

    // The per-line width formula used for the cut paragraph mirrors parley's `full_width`;
    // pin the equivalence so a change in parley's formula doesn't silently diverge.
    let unlimited = layout_text("ab\rlonger");
    let per_line_max = unlimited.paragraphs[0]
        .layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            metrics.inline_min_coord + metrics.advance
        })
        .fold(0.0f32, f32::max);
    assert_eq!(per_line_max, unlimited.paragraphs[0].layout.full_width());
}

#[test]
fn test_max_lines_below_line_limit() {
    let limited = layout_with_max_lines("a\nb\nc", 2);
    // Within the visible text: hit-testing stays active.
    assert!(!limited.below_line_limit(PhysicalLength::zero()));
    assert!(!limited.below_line_limit(limited.height - PhysicalLength::new(1.0)));
    // At and below the bottom of the last kept line: dropped-line territory.
    assert!(limited.below_line_limit(limited.height));
    assert!(limited.below_line_limit(limited.height + PhysicalLength::new(100.0)));

    // Without an active cut nothing is below the limit, no matter the y.
    let unlimited = layout_text("a\nb\nc");
    assert!(!unlimited.below_line_limit(unlimited.height + PhysicalLength::new(100.0)));

    // paragraph_by_y honors the guard, so no hit-testing consumer sees dropped lines.
    assert!(limited.paragraph_by_y(limited.height).is_none());
    assert!(limited.paragraph_by_y(PhysicalLength::zero()).is_some());
}

#[test]
fn test_max_lines_caps_height() {
    let unlimited = layout_text("a\nb\nc");
    let limited = layout_with_max_lines("a\nb\nc", 1);
    assert!(limited.height < unlimited.height);
    assert!(limited.height > PhysicalLength::zero());
    // The capped height matches the bottom of the last kept line.
    let first_line_bottom = PhysicalLength::new(
        limited.paragraphs[0].layout.lines().next().unwrap().metrics().block_max_coord,
    );
    assert_eq!(limited.height, first_line_bottom);
}

type XRange = (f32, f32);

/// Lays out `text` on one line, elided to `width`, and returns the kept glyph x ranges and
/// the ellipsis x range of each run on that line.
fn elided_line(
    font_ctx: &mut FontContext,
    text: &str,
    width: f32,
    force_elision: bool,
) -> Vec<(Vec<XRange>, Option<XRange>)> {
    let layout = layout_text_in_context(
        font_ctx,
        text,
        &super::shaping::plain_builder_for_tests(),
        LayoutOptions {
            max_width: Some(LogicalLength::new(width)),
            text_overflow: TextOverflow::Elide,
            ..Default::default()
        },
    );
    let paragraph = &layout.paragraphs[0];
    let line = paragraph.layout.lines().next().unwrap();
    let elision = layout.line_elision(
        &line,
        paragraph.layout.is_rtl(),
        force_elision,
        paragraph.x(layout.quote_step),
    );
    let x_range = |glyph: parley::layout::Glyph| (glyph.x, glyph.x + glyph.advance);
    line.items()
        .filter_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
            _ => None,
        })
        .enumerate()
        .map(|(index, run)| match &elision {
            Some(elision) => (
                elision.glyphs(&run).map(x_range).collect(),
                elision.ellipsis_for_run(index).map(|(glyph, ..)| x_range(glyph)),
            ),
            None => (run.positioned_glyphs().map(x_range).collect(), None),
        })
        .collect()
}

/// Asserts that the line of `runs` has one ellipsis, within `width`, and no kept glyph under it.
fn assert_one_ellipsis_in_box(runs: &[(Vec<XRange>, Option<XRange>)], width: f32, context: &str) {
    let ellipses: Vec<_> = runs.iter().filter_map(|(_, ellipsis)| *ellipsis).collect();
    assert_eq!(ellipses.len(), 1, "expected one ellipsis, {context}");
    let (ellipsis_start, ellipsis_end) = ellipses[0];
    assert!(
        ellipsis_start >= -0.01 && ellipsis_end <= width + 0.01,
        "ellipsis at {ellipsis_start}..{ellipsis_end} outside the box, {context}"
    );
    let glyphs: Vec<_> = runs.iter().flat_map(|(glyphs, _)| glyphs).collect();
    assert!(
        glyphs
            .iter()
            .all(|&&(start, end)| end <= ellipsis_start + 0.01 || start >= ellipsis_end - 0.01),
        "glyphs under the ellipsis at {ellipsis_start}..{ellipsis_end}, {context}: {glyphs:?}"
    );
}

#[test]
fn test_elide_left_to_right_line() {
    let runs = elided_line(&mut test_font_context(), &"abc ".repeat(20), 100., false);
    let (glyphs, ellipsis) = &runs[0];
    let (ellipsis_start, ellipsis_end) = ellipsis.expect("the line overflows");
    assert!(ellipsis_end <= 100.);
    assert!(!glyphs.is_empty());
    assert!(glyphs.iter().all(|&(start, end)| start >= 0. && end <= ellipsis_start));
}

#[test]
fn test_elide_right_to_left_line() {
    // An overflowing right-to-left line spills out on the left, so it's cut off there (#14434).
    // The right-to-left mark makes a paragraph of Latin text right-to-left, like a file name that
    // starts with Arabic and ends in ".docx". The test font has no Hebrew, so those glyphs are
    // missing-glyph boxes, which still have an advance.
    let font_ctx = &mut test_font_context();
    for text in
        ["\u{5d0}\u{5d1}\u{5d2} ".repeat(20), alloc::format!("\u{200f}{}", "abc ".repeat(20))]
    {
        let runs = elided_line(font_ctx, &text, 100., false);
        let ellipses: Vec<_> = runs.iter().filter_map(|(_, ellipsis)| *ellipsis).collect();
        assert_eq!(ellipses.len(), 1, "expected one ellipsis on the line of {text:?}");
        let (ellipsis_start, ellipsis_end) = ellipses[0];
        assert!(ellipsis_start >= 0.);
        let glyphs: Vec<_> = runs.iter().flat_map(|(glyphs, _)| glyphs).collect();
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.iter().all(|&&(start, end)| start >= ellipsis_end - 0.01 && end <= 100.01),
            "glyphs outside the box or under the ellipsis: {glyphs:?}"
        );
        let left = glyphs.iter().map(|&&(start, _)| start).fold(f32::MAX, f32::min);
        assert!(
            left - ellipsis_end < 0.01,
            "the ellipsis ends at {ellipsis_end}, not at the first kept glyph at {left}"
        );
        let max_advance = glyphs.iter().map(|&&(start, end)| end - start).fold(0., f32::max);
        assert!(
            ellipsis_start < max_advance + 0.01,
            "more than one glyph was cut before the ellipsis at {ellipsis_start}"
        );
        let right = glyphs.iter().map(|&&(_, end)| end).fold(f32::MIN, f32::max);
        assert!(right > 99., "the kept text of {text:?} ends at {right}, not at the right edge");
    }
}

#[test]
fn test_elide_right_to_left_line_that_fits() {
    // parley hangs the trailing space past the left edge, which isn't an overflow.
    let runs = elided_line(&mut test_font_context(), "\u{5d0}\u{5d1}\u{5d2} ", 100., false);
    assert!(runs.iter().all(|(_, ellipsis)| ellipsis.is_none()));
    assert_eq!(runs.iter().map(|(glyphs, _)| glyphs.len()).sum::<usize>(), 4);
}

#[test]
fn test_elide_line_of_several_runs() {
    // Uppercase words stand in for right-to-left text: right-to-left marks lay them out from
    // right to left, one glyph run per word, and an isolate holds them in a left-to-right
    // paragraph. The line is cut once, wherever that falls, even when the overflowing run ends
    // closer to the box edge than the ellipsis is wide, which put the ellipsis partly outside the
    // box.
    let font_ctx = &mut test_font_context();
    for text in [
        "\u{200f}ALPHA\u{200f} BETA\u{200f} gamma delta\u{200f} EPSILON\u{200f} ZETA",
        "alpha beta \u{2067}GAMMA\u{200f} DELTA\u{2069} epsilon zeta",
    ] {
        assert!(
            elided_line(font_ctx, text, 1000., false).len() > 1,
            "{text:?} lays out as one run"
        );
        for width in [40., 70., 105.] {
            assert_one_ellipsis_in_box(
                &elided_line(font_ctx, text, width, false),
                width,
                &alloc::format!("{text:?} at {width}px"),
            );
        }
    }
}

#[test]
fn test_elide_vertically_truncated_line_of_several_runs() {
    // A line that fits but whose lines below were dropped gets one ellipsis, not one per run.
    let font_ctx = &mut test_font_context();
    for (text, is_rtl) in [
        ("\u{200f}ONE\u{200f} TWO\u{200f} three four", true),
        ("one two \u{2067}THREE\u{200f} FOUR\u{2069}", false),
    ] {
        let runs = elided_line(font_ctx, text, 200., true);
        assert!(runs.len() > 1, "{text:?} lays out as one run");
        assert_one_ellipsis_in_box(&runs, 200., &alloc::format!("{text:?}"));
        let (ellipsis_start, ellipsis_end) =
            runs.iter().find_map(|(_, ellipsis)| *ellipsis).unwrap();
        let glyphs: Vec<_> = runs.iter().flat_map(|(glyphs, _)| glyphs).copied().collect();
        if is_rtl {
            let left = glyphs.iter().map(|&(start, _)| start).fold(f32::MAX, f32::min);
            assert!((left - ellipsis_end).abs() < 0.01, "ellipsis not next to the text");
        } else {
            let right = glyphs.iter().map(|&(_, end)| end).fold(f32::MIN, f32::max);
            assert!((right - ellipsis_start).abs() < 0.01, "ellipsis not next to the text");
        }
    }
}

#[test]
fn test_control_glyphs() {
    // Fonts have no glyph for a tab, which rendered as a missing-glyph box (#10177)
    let cases: [(&str, &[bool]); 3] = [
        ("ab", &[]),
        ("ab\tc\u{7}", &[false, false, true, false, true]),
        // A right-to-left paragraph is laid out in reverse.
        ("\u{5d0}\t\u{5d1}\u{5d2}", &[false, false, true, false]),
    ];
    for (text, expected) in cases {
        let layout = layout_text(text);
        let paragraph = &layout.paragraphs[0];
        let line = paragraph.layout.lines().next().unwrap();
        assert_eq!(paragraph.control_glyphs(&line), expected, "{text:?}");
    }

    let layout = layout_text("ab\tc\u{7}");
    let paragraph = &layout.paragraphs[0];
    let line = paragraph.layout.lines().next().unwrap();
    let missing_glyphs = line
        .items()
        .filter_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
            _ => None,
        })
        .flat_map(|run| run.glyphs().map(|glyph| glyph.id == 0).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(missing_glyphs, paragraph.control_glyphs(&line));
}

#[test]
fn reshaping_reuses_unchanged_paragraphs() {
    let builder = super::shaping::wrap_builder_for_tests();
    let mut font_ctx = test_font_context();
    let source = plain_source("one\ntwo\r\nthree\nfour", &builder);
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, None);
    let options =
        || LayoutOptions { max_width: Some(LogicalLength::new(50.)), ..Default::default() };
    let laid_out =
        layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options(), None);
    let (paragraphs, _) = laid_out.dismantle();

    let edited = "one\nthe second paragraph\n\nthree\nfour";
    let previous = Some((paragraphs, source));
    let source = plain_source(edited, &builder);
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, previous);
    let reused: Vec<bool> = paragraphs.iter().map(|p| p.broken_for.is_some()).collect();
    assert_eq!(reused, [true, false, false, true, true]);
    let texts: Vec<&str> = paragraphs.iter().map(|p| &edited[p.range.clone()]).collect();
    assert_eq!(texts, ["one", "the second paragraph", "", "three", "four"]);

    let relaid =
        layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options(), None);
    let fresh = layout_text_with_builder(edited, builder.clone(), options());
    let ys = |layout: &Layout| layout.paragraphs.iter().map(|p| p.y).collect::<Vec<_>>();
    assert_eq!(ys(&relaid), ys(&fresh));
    assert_eq!((relaid.max_width, relaid.height), (fresh.max_width, fresh.height));

    // Nothing is reused from paragraphs shaped differently.
    let (paragraphs, _) = relaid.dismantle();
    let previous = Some((paragraphs, source));
    let source = plain_source(edited, &super::shaping::plain_builder_for_tests());
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, previous);
    assert!(paragraphs.iter().all(|p| p.broken_for.is_none()));
}

#[test]
fn reshaping_reuses_unchanged_styled_paragraphs() {
    let builder = super::shaping::wrap_builder_for_tests();
    let mut font_ctx = test_font_context();
    let source = markdown_source("one\\\n**two**\\\n`three`\\\nfour", &builder);
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, None);
    let options = LayoutOptions::default;
    let laid_out =
        layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options(), None);
    let (paragraphs, _) = laid_out.dismantle();

    // The second paragraph has the same text in another style.
    let previous = Some((paragraphs, source));
    let source = markdown_source("one\\\n*two*\\\nnew\\\n`three`\\\nfour", &builder);
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, previous);
    let reused: Vec<bool> = paragraphs.iter().map(|p| p.broken_for.is_some()).collect();
    assert_eq!(reused, [true, false, false, true, true]);
    let ranges: Vec<_> = paragraphs.iter().map(|p| p.range.clone()).collect();
    assert_eq!(ranges, [0..3, 4..7, 8..11, 12..17, 18..22]);

    // Nothing is reused for another link color.
    let laid_out =
        layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), options(), None);
    let (paragraphs, _) = laid_out.dismantle();
    let text = crate::styled_text::StyledText::from_markdown("one").unwrap();
    let recolored = TextSource::new(
        PlainOrStyledText::Styled(text),
        builder.clone(),
        Color::from_rgb_u8(255, 0, 0),
    );
    let paragraphs = create_text_paragraphs(&recolored, &mut font_ctx, Some((paragraphs, source)));
    assert!(paragraphs.iter().all(|p| p.broken_for.is_none()));
}

#[test]
fn measuring_content_widths_reuses_unchanged_paragraphs() {
    let builder = super::shaping::wrap_builder_for_tests();
    let mut font_ctx = test_font_context();
    let source = plain_source("one\ntwo words\nthree", &builder);
    let measured = paragraph_content_widths(&source, &mut font_ctx, None);
    // Widths that measuring can't yield tell the reused paragraphs.
    let reused = parley::ContentWidths { min: -1., max: -1. };
    let previous = Some((measured.iter().map(|_| reused).collect(), source));

    let edited = plain_source("one\ntwo longer words\nand\nthree", &builder);
    let widths = paragraph_content_widths(&edited, &mut font_ctx, previous);
    let fresh = paragraph_content_widths(&edited, &mut font_ctx, None);
    let maxes = |widths: &[parley::ContentWidths]| widths.iter().map(|w| w.max).collect::<Vec<_>>();
    assert_eq!(maxes(&widths), [-1., fresh[1].max, fresh[2].max, -1.]);
}

fn layout_markdown_with_builder(
    markdown: &str,
    builder: super::shaping::LayoutWithoutLineBreaksBuilder,
    options: LayoutOptions,
) -> Layout {
    let mut font_ctx = test_font_context();
    let source = markdown_source(markdown, &builder);
    let paragraphs = create_text_paragraphs(&source, &mut font_ctx, None);
    let scale_factor = builder.scale_factor;
    layout(&builder, &mut font_ctx, paragraphs, scale_factor, options, None)
}

fn layout_markdown(markdown: &str, options: LayoutOptions) -> Layout {
    layout_markdown_with_builder(markdown, super::shaping::wrap_builder_for_tests(), options)
}

const QUOTED_TEXT: &str = "> The quick brown fox jumps over the lazy dog again and again";

fn quote_step(scale_factor: f32) -> f32 {
    (DEFAULT_FONT_SIZE.get() * scale_factor * super::shaping::QUOTE_INDENT_EM).round()
}

#[test]
fn quote_paragraph_x_per_depth() {
    let layout = layout_markdown("a\n\n> b\n>> c", LayoutOptions::default());
    let xs: Vec<f32> = layout.paragraphs.iter().map(|p| p.x(layout.quote_step).get()).collect();
    assert_eq!(xs, [0.0, quote_step(1.0), 2.0 * quote_step(1.0)]);

    let builder = super::shaping::LayoutWithoutLineBreaksBuilder::new(
        None,
        None,
        TextWrap::WordWrap,
        None,
        ScaleFactor::new(2.0),
    );
    let layout = layout_markdown_with_builder("> b", builder, LayoutOptions::default());
    assert_eq!(layout.paragraphs[0].x(layout.quote_step).get(), quote_step(2.0));
}

#[test]
fn quote_wraps_within_reduced_width() {
    let max_width = LogicalLength::new(150.);
    let options = || LayoutOptions { max_width: Some(max_width), ..LayoutOptions::default() };
    let quoted = layout_markdown(QUOTED_TEXT, options());
    let plain = layout_markdown(&QUOTED_TEXT[2..], options());

    let paragraph = &quoted.paragraphs[0];
    for line in paragraph.layout.lines() {
        let metrics = line.metrics();
        let right =
            paragraph.x(quoted.quote_step).get() + metrics.inline_min_coord + metrics.advance
                - metrics.hanging_advance;
        assert!(right <= max_width.get() + 0.5, "line ends at {right}");
    }
    assert!(paragraph.layout.lines().len() >= plain.paragraphs[0].layout.lines().len());
}

#[test]
fn quote_indent_counts_toward_max_width() {
    let builder = super::shaping::plain_builder_for_tests;
    let quoted = layout_markdown_with_builder("> word", builder(), LayoutOptions::default());
    let plain = layout_markdown_with_builder("word", builder(), LayoutOptions::default());
    assert_eq!(quoted.max_width.get(), plain.max_width.get() + quote_step(1.0));
}

#[test]
fn link_hit_test_respects_quote_indent() {
    let layout = layout_markdown("> [link](u)", LayoutOptions::default());
    let paragraph = &layout.paragraphs[0];
    let y = paragraph.y.get() + paragraph.layout.height() / 2.;
    assert_eq!(link_in_layout(&layout, PhysicalPoint::new(1., y)), None);
    assert_eq!(
        link_in_layout(&layout, PhysicalPoint::new(paragraph.x(layout.quote_step).get() + 2., y))
            .as_deref(),
        Some("u")
    );
}

#[test]
fn selection_and_cursor_respect_quote_indent() {
    let layout = layout_markdown("> quoted", LayoutOptions::default());
    let paragraph = &layout.paragraphs[0];
    let x = paragraph.x(layout.quote_step);
    let start = paragraph.range.start;
    let y = paragraph.y.get() + paragraph.layout.height() / 2.;

    let everything = PhysicalLength::new(f32::NEG_INFINITY)..PhysicalLength::new(f32::INFINITY);
    let spans = layout.selection_geometry(start..paragraph.range.end, &everything, f32::round);
    assert_eq!(spans.0[0].x().start, x.get());

    assert_eq!(layout.byte_offset_from_point(PhysicalPoint::new(x.get() + 1., y)).0, start);
    let cursor = layout.cursor_rect_for_byte_offset(
        start,
        crate::items::TextCursorAffinity::default(),
        PhysicalLength::new(1.),
    );
    assert_eq!(cursor.origin.x, x.get());
}

#[test]
fn elision_in_quote_respects_indent() {
    let max_width = LogicalLength::new(100.);
    let options = LayoutOptions {
        max_width: Some(max_width),
        text_overflow: TextOverflow::Elide,
        ..LayoutOptions::default()
    };
    let layout = layout_markdown_with_builder(
        QUOTED_TEXT,
        super::shaping::plain_builder_for_tests(),
        options,
    );
    let paragraph = &layout.paragraphs[0];
    let x = paragraph.x(layout.quote_step);
    let line = paragraph.layout.lines().next().unwrap();
    let elision = layout.line_elision(&line, paragraph.layout.is_rtl(), false, x).unwrap();
    let mut elided = false;
    let runs = line.items().filter_map(|item| match item {
        parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
        _ => None,
    });
    for (run_index, run) in runs.enumerate() {
        let Some((ellipsis, ..)) = elision.ellipsis_for_run(run_index) else { continue };
        elided = true;
        let kept_end = elision.glyphs(&run).last().map_or(0., |glyph| glyph.x + glyph.advance);
        assert!(kept_end + ellipsis.advance <= (max_width.get() - x.get()) + 0.5);
    }
    assert!(elided);
}

fn drawn_line_indices(layout: &Layout, band: &Range<PhysicalLength>, last: usize) -> Vec<usize> {
    let paragraph = &layout.paragraphs[0];
    paragraph
        .drawn_lines(layout, layout.y_offset + paragraph.y, band, last)
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn drawn_lines_follow_visible_band() {
    let options =
        LayoutOptions { max_width: Some(LogicalLength::new(150.)), ..LayoutOptions::default() };
    let layout = layout_markdown(QUOTED_TEXT, options);
    let line_count = layout.paragraphs[0].layout.lines().len();
    assert!(line_count >= 3);
    let last = line_count - 1;
    let everything = PhysicalLength::new(f32::MIN)..PhysicalLength::new(f32::MAX);
    assert_eq!(drawn_line_indices(&layout, &everything, last), (0..line_count).collect::<Vec<_>>());

    let far_below = PhysicalLength::new(10_000.)..PhysicalLength::new(20_000.);
    assert_eq!(drawn_line_indices(&layout, &far_below, last), Vec::<usize>::new());
}

#[test]
fn drawn_lines_stop_at_max_lines_cut() {
    let options = LayoutOptions {
        max_width: Some(LogicalLength::new(150.)),
        max_lines: Some(2),
        ..LayoutOptions::default()
    };
    let layout = layout_markdown(QUOTED_TEXT, options);
    let cut = layout.visible_extent().unwrap();
    assert_eq!((cut.last_paragraph, cut.last_line), (0, 1));
    let everything = PhysicalLength::new(f32::MIN)..PhysicalLength::new(f32::MAX);
    assert_eq!(drawn_line_indices(&layout, &everything, cut.last_line), [0, 1]);
}

#[test]
fn drawn_lines_skip_lines_clipped_off_the_top() {
    let options = LayoutOptions {
        max_width: Some(LogicalLength::new(150.)),
        max_height: Some(LogicalLength::new(20.)),
        vertical_align: TextVerticalAlignment::Bottom,
        text_overflow: TextOverflow::Elide,
        ..LayoutOptions::default()
    };
    let layout = layout_markdown(QUOTED_TEXT, options);
    let last = layout.visible_extent().unwrap().last_line;
    assert!(last >= 2);
    let everything = PhysicalLength::new(f32::MIN)..PhysicalLength::new(f32::MAX);
    assert_eq!(drawn_line_indices(&layout, &everything, last), [last]);
}

mod images {
    use super::*;
    use crate::graphics::{Image, Rgba8Pixel, SharedPixelBuffer};
    use crate::items::TextCursorAffinity;
    use crate::styled_text::{Paragraph, StyledText};
    use crate::textlayout::sharedparley::shaping::{
        LayoutWithoutLineBreaksBuilder, wrap_builder_for_tests,
    };

    fn blank(width: u32, height: u32) -> Image {
        Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(width, height))
    }

    /// Parses `markdown`. An image with the source `40x60` loads at that size, any other fails.
    fn styled(markdown: &str) -> StyledText {
        let (paragraphs, errors) = i_slint_common::styled_text::parse_interpolated::<_, &[Paragraph]>(
            markdown,
            &[],
            &mut |_, src, _| {
                let (width, height) = src.split_once('x')?;
                Some(blank(width.parse().ok()?, height.parse().ok()?))
            },
        );
        assert!(errors.is_empty(), "{errors:?}");
        StyledText { paragraphs: paragraphs.as_slice().into() }
    }

    fn source(markdown: &str, builder: &LayoutWithoutLineBreaksBuilder) -> TextSource {
        TextSource::new(
            PlainOrStyledText::Styled(styled(markdown)),
            builder.clone(),
            Color::default(),
        )
    }

    fn lay_out_with(
        markdown: &str,
        builder: LayoutWithoutLineBreaksBuilder,
        options: LayoutOptions,
    ) -> Layout {
        let mut font_ctx = test_font_context();
        let paragraphs = create_text_paragraphs(&source(markdown, &builder), &mut font_ctx, None);
        let scale_factor = builder.scale_factor;
        layout(&builder, &mut font_ctx, paragraphs, scale_factor, options, None)
    }

    fn width(width: f32) -> LayoutOptions {
        LayoutOptions { max_width: Some(LogicalLength::new(width)), ..Default::default() }
    }

    fn lay_out(markdown: &str) -> Layout {
        lay_out_with(markdown, wrap_builder_for_tests(), LayoutOptions::default())
    }

    /// The boxes of the first paragraph, as (line, rectangle in layout coordinates).
    fn boxes(layout: &Layout) -> Vec<(usize, PhysicalRect)> {
        let paragraph = &layout.paragraphs[0];
        let x = paragraph.x(layout.quote_step).get();
        let mut boxes = Vec::new();
        for (index, line) in paragraph.layout.lines().enumerate() {
            for item in line.items() {
                if let parley::PositionedLayoutItem::InlineBox(b) = item {
                    let rect = PhysicalRect::new(
                        PhysicalPoint::new(x + b.x, b.y),
                        PhysicalSize::new(b.width, b.height),
                    );
                    boxes.push((index, rect));
                }
            }
        }
        boxes
    }

    fn the_box(layout: &Layout) -> PhysicalRect {
        let boxes = boxes(layout);
        assert_eq!(boxes.len(), 1, "{boxes:?}");
        boxes[0].1
    }

    fn line_count(layout: &Layout) -> usize {
        layout.paragraphs.iter().map(|p| p.layout.lines().len()).sum()
    }

    /// The horizontal extents that selecting `range` of the raw text highlights.
    fn highlight(layout: &Layout, range: Range<usize>) -> Vec<Range<f32>> {
        let band = PhysicalLength::new(f32::NEG_INFINITY)..PhysicalLength::new(f32::INFINITY);
        layout.selection_geometry(range, &band, |x| x).0.iter().map(|span| span.x()).collect()
    }

    fn covers(spans: &[Range<f32>], rect: PhysicalRect) -> bool {
        spans.iter().any(|s| s.start <= rect.min_x() + 0.5 && s.end >= rect.max_x() - 0.5)
    }

    fn click(layout: &Layout, x: f32, rect: PhysicalRect) -> Option<std::string::String> {
        link_in_layout(layout, PhysicalPoint::new(x, rect.center().y))
    }

    /// The bottom of an image sits on the baseline, and only a taller image than the text grows the line.
    #[test]
    fn image_sits_on_the_baseline_and_grows_the_line() {
        let text_height = lay_out("ab").height.get();

        let layout = lay_out("ab ![c](40x60) d");
        let rect = the_box(&layout);
        assert_eq!(rect.size, PhysicalSize::new(40., 60.));
        let baseline = layout.paragraphs[0].layout.lines().next().unwrap().metrics().baseline;
        assert!((rect.max_y() - baseline).abs() <= 0.5, "{rect:?} on {baseline}");
        assert!(layout.height.get() >= 60.);

        // A small image doesn't grow the line.
        assert_eq!(lay_out("ab ![c](40x8) d").height.get(), text_height);
    }

    /// A line breaks before and after an image, also without spaces.
    #[test]
    fn image_wraps_like_a_word() {
        let layout = lay_out_with("foo![c](40x20)bar", wrap_builder_for_tests(), width(50.));
        assert_eq!(line_count(&layout), 3);
        assert_eq!(boxes(&layout)[0].0, 1);
    }

    /// A narrow width shrinks an image and keeps its aspect ratio; a wider one restores its natural size.
    #[test]
    fn image_shrinks_to_the_width_and_never_enlarges() {
        let builder = wrap_builder_for_tests();
        let mut font_ctx = test_font_context();
        let mut paragraphs =
            create_text_paragraphs(&source("![c](200x100)", &builder), &mut font_ctx, None);
        // The same paragraphs, as the cache reuses them.
        for (max_width, expected) in [
            (Some(400.), (200., 100.)),
            (Some(120.), (120., 60.)),
            (None, (200., 100.)),
            (Some(50.), (50., 25.)),
            (Some(300.), (200., 100.)),
        ] {
            let options = LayoutOptions {
                max_width: max_width.map(LogicalLength::new),
                ..Default::default()
            };
            let layout =
                layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.), options, None);
            let rect = the_box(&layout);
            assert_eq!((rect.width(), rect.height()), expected, "at {max_width:?}");
            assert_eq!(layout.height.get(), layout.paragraphs[0].layout.height());
            assert!(layout.height.get() >= expected.1 && layout.height.get() < expected.1 + 10.);
            paragraphs = layout.dismantle().0;
        }
    }

    /// Without any width, an image has no size, also with a quote indent on top.
    #[test]
    fn image_at_width_zero() {
        for markdown in ["a ![x](40x60) b", "> ![x](40x60)"] {
            let layout = lay_out_with(markdown, wrap_builder_for_tests(), width(0.));
            assert_eq!(the_box(&layout).size, PhysicalSize::zero(), "{markdown}");
        }
    }

    /// The indent of a quote takes from the width that an image has.
    #[test]
    fn image_in_a_quote_shrinks_by_the_indent() {
        let layout = lay_out_with("> ![c](200x100)", wrap_builder_for_tests(), width(120.));
        assert_eq!(the_box(&layout).width(), 120. - quote_step(1.));
    }

    /// The height of the element does not scale an image.
    #[test]
    fn image_keeps_its_size_when_taller_than_the_element() {
        let options = LayoutOptions { max_height: Some(LogicalLength::new(10.)), ..width(400.) };
        let layout = lay_out_with("![c](40x60)", wrap_builder_for_tests(), options);
        assert_eq!(the_box(&layout).size, PhysicalSize::new(40., 60.));
    }

    /// The box is the natural size in logical pixels.
    #[test]
    fn scale_factor_scales_the_box() {
        let builder = LayoutWithoutLineBreaksBuilder::new(
            None,
            None,
            TextWrap::WordWrap,
            None,
            ScaleFactor::new(2.),
        );
        let layout = lay_out_with("![c](40x60)", builder.clone(), width(400.));
        assert_eq!(the_box(&layout).size, PhysicalSize::new(80., 120.));
        let layout = lay_out_with("![c](40x60)", builder, width(20.));
        assert_eq!(the_box(&layout).size, PhysicalSize::new(40., 60.));
    }

    /// The minimum width of a paragraph holds its widest image at its natural size.
    #[test]
    fn content_widths_hold_the_natural_width() {
        let builder = content_widths_builder(FontRequest::default(), ScaleFactor::new(1.));
        let widths = |markdown: &str| {
            let source = source(markdown, &builder);
            let widths = paragraph_content_widths(&source, &mut test_font_context(), None)[0];
            (widths.min, widths.max)
        };
        let (min, max) = widths("abc ![c](100x10) def");
        assert_eq!(min, 100.);
        assert!(max > 140.);
        assert_eq!(widths(">> ![c](100x10)").0, 100. + 2. * quote_step(1.));

        // Without a width limit, the image adds no line break.
        let layout = lay_out("abc ![c](100x10) def");
        assert_eq!(line_count(&layout), 1);
        assert_eq!(the_box(&layout).width(), 100.);
    }

    /// An image is clickable if it is in a link, also with an empty alt text, and not beside it.
    #[test]
    fn links_cover_their_images() {
        let layout = lay_out("x [![c](40x40)](u) y");
        let rect = the_box(&layout);
        assert_eq!(click(&layout, rect.center().x, rect).as_deref(), Some("u"));
        assert_eq!(click(&layout, rect.min_x() - 2., rect), None);
        assert_eq!(click(&layout, rect.max_x() + 2., rect), None);

        let layout = lay_out("[see ![c](40x40)](u)");
        let rect = the_box(&layout);
        assert_eq!(click(&layout, rect.center().x, rect).as_deref(), Some("u"));
        assert_eq!(click(&layout, 2., rect).as_deref(), Some("u"));

        for markdown in ["[![](40x40)](u)", "x [see ![](40x40)](u) y", "[![](40x40) see](u)"] {
            let layout = lay_out(markdown);
            let rect = the_box(&layout);
            assert_eq!(click(&layout, rect.center().x, rect).as_deref(), Some("u"), "{markdown}");
        }
        for markdown in ["x ![](40x40)[a](u) y", "x [a](u)![](40x40) y"] {
            let layout = lay_out(markdown);
            let rect = the_box(&layout);
            assert_eq!(click(&layout, rect.center().x, rect), None, "{markdown}");
        }
    }

    /// An autolink inside a link opens its own target; what is beside it opens the outer one.
    #[test]
    fn autolink_inside_a_link_wins_the_click_on_it() {
        // The raw text is "ia http://h z", with the alt text at 0..1.
        let layout = lay_out("[![i](40x60)a <http://h> z](u)");
        let rect = the_box(&layout);
        let y = rect.max_y() - 2.;
        let link_at = |x| link_in_layout(&layout, PhysicalPoint::new(x, y));
        let text_x = |offset| {
            let affinity = TextCursorAffinity::NextCharacter;
            let width = PhysicalLength::new(1.);
            layout.cursor_rect_for_byte_offset(offset, affinity, width).origin.x
        };
        let middle = |offset| (text_x(offset) + text_x(offset + 1)) / 2.;
        assert_eq!(link_at(rect.center().x).as_deref(), Some("u"));
        assert_eq!(link_at(middle(1)).as_deref(), Some("u"));
        assert_eq!(link_at(middle(5)).as_deref(), Some("http://h"));
        assert_eq!(link_at(middle(12)).as_deref(), Some("u"));
    }

    /// A selection takes an image only with a byte of its alt text.
    #[test]
    fn a_selection_takes_an_image_with_a_byte_of_its_alt_text() {
        // The raw text is "seea catend", with the alt text at 3..8.
        let layout = lay_out("see![a cat](40x20)end");
        let rect = the_box(&layout);
        for range in [0..3, 8..11] {
            assert!(!covers(&highlight(&layout, range.clone()), rect), "{range:?}");
        }
        for range in [0..4, 7..11, 4..5, 3..8, 0..11] {
            assert!(covers(&highlight(&layout, range.clone()), rect), "{range:?}");
        }
    }

    /// The two halves of an image are the two ends of its alt text.
    #[test]
    fn hit_test_and_cursor_on_an_image() {
        // The raw text is "ab a cat cd", with the alt text at 3..8.
        let layout = lay_out("ab ![a cat](40x60) cd");
        let rect = the_box(&layout);
        let offset_at = |x| layout.byte_offset_from_point(PhysicalPoint::new(x, rect.center().y)).0;
        assert_eq!(offset_at(rect.min_x() + 2.), 3);
        assert_eq!(offset_at(rect.max_x() - 2.), 8);
        assert_eq!(offset_at(1000.), 11);

        let cursor_x = |offset| {
            let affinity = TextCursorAffinity::NextCharacter;
            layout.cursor_rect_for_byte_offset(offset, affinity, PhysicalLength::new(1.)).origin.x
        };
        assert_eq!(cursor_x(3), rect.min_x());
        assert_eq!(cursor_x(8), rect.max_x());
    }

    /// Only the box of an image with an empty alt text counts as such an image.
    #[test]
    fn hit_test_of_an_image_without_alt_text() {
        let layout = lay_out("ab ![](40x60) ![x](40x60)");
        let boxes = boxes(&layout);
        let on = |point| layout.is_on_image_without_alt(point);
        assert!(on(boxes[0].1.center()));
        assert!(!on(boxes[1].1.center()));
        assert!(!on(PhysicalPoint::new(boxes[0].1.min_x() - 2., boxes[0].1.center().y)));
        assert!(!on(PhysicalPoint::new(boxes[0].1.center().x, boxes[0].1.max_y() + 2.)));
    }

    /// The layer over a selected image lets the image through, also for an opaque color.
    #[test]
    fn selection_tint_is_see_through() {
        let tint = |alpha| image_selection_tint(Color::from_argb_u8(alpha, 1, 2, 3));
        assert_eq!(tint(255), Color::from_argb_u8(102, 1, 2, 3));
        assert_eq!(tint(50), Color::from_argb_u8(50, 1, 2, 3));
    }

    /// A browser image that finishes loading leaves the text equal, so the paragraphs around it
    /// are reused and its own isn't.
    #[test]
    fn a_changed_image_box_shapes_its_paragraph_again() {
        let builder = wrap_builder_for_tests();
        let mut font_ctx = test_font_context();
        let text = styled("one\n\n![a](40x60)\n\nthree");
        let source = || {
            let text = PlainOrStyledText::Styled(text.clone());
            TextSource::new(text, builder.clone(), Color::default())
        };
        let loading = || {
            let mut source = source();
            assert!(source.image_boxes[1][0].is_some());
            source.image_boxes[1][0] = None;
            source
        };

        let paragraphs = create_text_paragraphs(&source(), &mut font_ctx, None);
        let (paragraphs, _) =
            layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.0), width(400.), None)
                .dismantle();
        let paragraphs =
            create_text_paragraphs(&source(), &mut font_ctx, Some((paragraphs, loading())));
        let reused: Vec<bool> = paragraphs.iter().map(|p| p.broken_for.is_some()).collect();
        assert_eq!(reused, [true, false, true]);

        // Widths that measuring can't yield tell the reused paragraphs.
        let stale = parley::ContentWidths { min: -1., max: -1. };
        let previous = Some((std::vec![stale; 3], loading()));
        let widths = paragraph_content_widths(&source(), &mut font_ctx, previous);
        let reused: Vec<bool> = widths.iter().map(|w| w.max == -1.).collect();
        assert_eq!(reused, [true, false, true]);
    }

    /// In right-to-left text, the start of the alt text is on the right of the image.
    #[test]
    fn right_to_left_text() {
        // "אב ", the alt text "x" at 5..6, " גד".
        let layout = lay_out("\u{5d0}\u{5d1} ![x](40x20) \u{5d2}\u{5d3}");
        let rect = the_box(&layout);
        let offset_at = |x| layout.byte_offset_from_point(PhysicalPoint::new(x, rect.center().y)).0;
        // The leading half is the right one.
        assert_eq!(offset_at(rect.max_x() - 2.), 5);
        assert_eq!(offset_at(rect.min_x() + 2.), 6);
        assert!(covers(&highlight(&layout, 5..6), rect));
        assert!(!covers(&highlight(&layout, 0..5), rect));
        assert!(!covers(&highlight(&layout, 6..11), rect));

        let affinity = TextCursorAffinity::NextCharacter;
        let cursor = layout.cursor_rect_for_byte_offset(5, affinity, PhysicalLength::new(1.));
        assert!((cursor.origin.x - rect.max_x()).abs() <= 1., "{cursor:?} {rect:?}");
    }

    /// An image with an empty alt text is selected with the text on both sides of it,
    /// or at an edge with all of the text.
    #[test]
    fn selection_of_an_empty_alt_text() {
        // The image at the start: raw "ab".
        let layout = lay_out("![](40x20)ab");
        let rect = the_box(&layout);
        assert!(covers(&highlight(&layout, 0..2), rect));
        assert!(!covers(&highlight(&layout, 0..1), rect));
        assert!(!covers(&highlight(&layout, 1..2), rect));

        // At the end.
        let layout = lay_out("ab![](40x20)");
        let rect = the_box(&layout);
        assert!(covers(&highlight(&layout, 0..2), rect));
        assert!(!covers(&highlight(&layout, 1..2), rect));
        assert!(!covers(&highlight(&layout, 0..1), rect));

        // In the middle, where the selection needs text on both sides.
        let layout = lay_out("ab![](40x20)cd");
        let rect = the_box(&layout);
        assert!(covers(&highlight(&layout, 1..3), rect));
        assert!(!covers(&highlight(&layout, 0..2), rect));
        assert!(!covers(&highlight(&layout, 2..4), rect));

        // Alone, nothing can select it.
        let layout = lay_out("![](40x20)");
        assert_eq!(the_box(&layout).width(), 40.);
        assert!(highlight(&layout, 0..1).is_empty());
    }

    /// The line that `max-lines` cuts at ends at the right offset of the raw text.
    #[test]
    fn max_lines_with_images() {
        // The image takes the second of three lines.
        // Its alt text is longer than U+FFFC, so raw and layout offsets differ.
        let options = LayoutOptions { max_lines: Some(2), ..width(105.) };
        let layout =
            lay_out_with("ab ![an alt](100x20) cdefghijk", wrap_builder_for_tests(), options);
        assert_eq!(line_count(&layout), 3);
        assert_eq!(layout.line_limit_cut, Some((0, 1)));
        let below = PhysicalPoint::new(0., layout.height.get() + 5.);
        assert_eq!(layout.byte_offset_from_point(below).0, "ab an alt ".len());
    }

    /// An image without a box leaves its alt text, with the styles around it.
    #[test]
    fn failed_image_shows_its_alt_text() {
        for source in ["missing", "0x0"] {
            let layout = lay_out(&std::format!("a [`b` ![alt]({source})](u)"));
            let paragraph = &layout.paragraphs[0];
            assert!(boxes(&layout).is_empty());
            assert_eq!(paragraph.links[0].0, 2..7);
            assert_eq!(layout.max_width, lay_out("a [`b` alt](u)").max_width);
        }
    }

    /// A U+FFFC that is in the text is ordinary text, also next to an image.
    #[test]
    fn a_typed_object_replacement_character_gets_no_box() {
        let layout = lay_out("a\u{fffc}b");
        assert!(boxes(&layout).is_empty());

        // The image is at the raw offset 3, between the two typed characters.
        let layout = lay_out("\u{fffc}![c](40x20)\u{fffc}");
        let rect = the_box(&layout);
        assert!(rect.min_x() > 0.);
        assert!(covers(&highlight(&layout, 3..4), rect));
        assert!(!covers(&highlight(&layout, 0..3), rect));
        assert!(!covers(&highlight(&layout, 4..7), rect));
    }

    /// A `@markdown` image whose file is broken or missing at run time, but had a header at build
    /// time, leaves a gap of its size, as `@image-url` does.
    #[cfg(all(feature = "image-decoders", not(target_arch = "wasm32")))]
    #[test]
    fn image_with_only_a_header_leaves_a_gap_of_its_size() {
        let header = crate::graphics::ImageHeader { width: 60, height: 40, animated: false };
        let image = crate::graphics::load_image_from_path(
            std::path::Path::new("/no/such/file.png"),
            Some(header),
        )
        .unwrap();
        let text = crate::styled_text::parse_markdown("![c](x.png)", &[], &[image]);
        let builder = wrap_builder_for_tests();
        let mut font_ctx = test_font_context();
        let source =
            TextSource::new(PlainOrStyledText::Styled(text), builder.clone(), Color::default());
        let paragraphs = create_text_paragraphs(&source, &mut font_ctx, None);
        let options = LayoutOptions::default();
        let layout =
            layout(&builder, &mut font_ctx, paragraphs, ScaleFactor::new(1.), options, None);
        assert_eq!(the_box(&layout).size, PhysicalSize::new(60., 40.));
    }
}
