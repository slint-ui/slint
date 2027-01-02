// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore bidi

use super::shaping::{create_text_paragraphs, paragraph_content_widths, paragraph_ranges};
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

fn styled_layout(markdown: &str) -> Layout {
    layout_markdown_with_builder(
        markdown,
        super::shaping::plain_builder_for_tests(),
        LayoutOptions::default(),
    )
}

#[test]
fn inline_code_padding_is_an_object_outside_the_text() {
    // Parley wants a U+FFFC in the text for each inline box that takes room, so the left padding
    // of each code has one in the layout's text, but not in the paragraph's.
    let layout = styled_layout("a `b` c `d`");
    let paragraph = &layout.paragraphs[0];
    assert_eq!(paragraph.range, 0.."a b c d".len());
    assert_eq!(paragraph.objects, [2, 6]);
    assert_eq!(paragraph.code_ranges, [8..9, 18..19]);
    for offset in 0..=paragraph.range.len() {
        assert_eq!(paragraph.text_offset(paragraph.layout_offset(offset)), offset);
    }
    // On or right after what the layout added before a code is the start of that code.
    assert_eq!(paragraph.text_offset(3), 2);
    assert_eq!(paragraph.text_offset(5), 2);
    assert_eq!(paragraph.text_offset(8), 2);
    assert_eq!(paragraph.text_offset(9), 3);
}

/// For each inline code padding at `width`: its line, and whether it is the first or the last
/// item of that line.
fn paddings_at(markdown: &str, width: f32) -> Vec<(usize, bool, bool)> {
    let layout = layout_markdown(
        markdown,
        LayoutOptions { max_width: Some(LogicalLength::new(width)), ..Default::default() },
    );
    let mut paddings = Vec::new();
    for (index, line) in layout.paragraphs[0].layout.lines().enumerate() {
        let items: Vec<_> = line
            .items()
            .filter(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => run.glyphs().next().is_some(),
                parley::PositionedLayoutItem::InlineBox(_) => true,
            })
            .collect();
        for (at, item) in items.iter().enumerate() {
            if let parley::PositionedLayoutItem::InlineBox(_) = item {
                paddings.push((index, at == 0, at + 1 == items.len()));
            }
        }
    }
    paddings
}

#[test]
fn inline_code_padding_stays_with_its_code() {
    // Code that starts the paragraph and is wider than the line, code that doesn't fit after
    // the padding, and code after a space: the padding never ends a line.
    for markdown in
        ["`one_long_piece_of_code` and text", "text `one_long_piece_of_code`", "a `b c d e f`"]
    {
        for width in (10..=400).step_by(3) {
            for (line, _, last) in paddings_at(markdown, width as f32) {
                assert!(!last, "{markdown:?} at {width}: a padding ends line {line}");
            }
        }
    }
}

#[test]
fn inline_code_padding_breaks_where_the_text_does() {
    // Glued to the character before it, code doesn't start a line, as without the padding. (Not
    // where the line is too narrow for the word the code is part of: overflow-wrap breaks it up.)
    for markdown in ["text text (`code`)", "text text word`code`"] {
        for width in (100..=400).step_by(3) {
            for (line, first, _) in paddings_at(markdown, width as f32) {
                assert!(
                    line == 0 || !first,
                    "{markdown:?} at {width}: a padding starts line {line}"
                );
            }
        }
    }
    // After a space, it can.
    let starts_a_line =
        |width| paddings_at("text text `code`", width).iter().any(|p| p.0 > 0 && p.1);
    assert!((10..=400).step_by(3).any(|width| starts_a_line(width as f32)));
}

#[test]
fn inline_code_cursor_positions_hit_test_back_to_their_offsets() {
    use crate::items::TextCursorAffinity;

    let text = "a `b` c `d`";
    let layout = styled_layout(text);
    let cursor_width = PhysicalLength::new(1.0);
    let x_at = |offset| {
        layout
            .cursor_rect_for_byte_offset(offset, TextCursorAffinity::NextCharacter, cursor_width)
            .origin
            .x
    };
    let len = layout.paragraphs[0].range.len();
    for offset in 0..=len {
        let (hit, _) = layout.byte_offset_from_point(PhysicalPoint::new(x_at(offset), 1.));
        assert_eq!(hit, offset, "cursor at {offset}");
    }
    // The left padding is a box with room, starting where the cursor before the code is.
    let boxes: Vec<_> = layout.paragraphs[0]
        .layout
        .lines()
        .flat_map(|line| line.items())
        .filter_map(|item| match item {
            parley::PositionedLayoutItem::InlineBox(inline_box) => Some(inline_box),
            parley::PositionedLayoutItem::GlyphRun(_) => None,
        })
        .collect();
    assert_eq!(boxes.len(), 2);
    assert!(boxes[0].width > 1.0);
    assert!((boxes[0].x - x_at(2)).abs() < 0.5, "{} vs {}", boxes[0].x, x_at(2));
}
