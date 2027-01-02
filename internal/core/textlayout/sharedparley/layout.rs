// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! From shaped paragraphs to a [`Layout`]: line breaking, alignment, and the elision and
//! `max-lines` cuts, plus the queries the entry points ask of the result.

use super::shaping::{Brush, TextParagraph};
use super::*;
use crate::items::TextCursorAffinity;

impl From<TextCursorAffinity> for parley::layout::Affinity {
    fn from(affinity: TextCursorAffinity) -> Self {
        match affinity {
            TextCursorAffinity::NextCharacter => Self::Downstream,
            TextCursorAffinity::PreviousCharacter => Self::Upstream,
        }
    }
}

impl From<parley::layout::Affinity> for TextCursorAffinity {
    fn from(affinity: parley::layout::Affinity) -> Self {
        match affinity {
            parley::layout::Affinity::Downstream => Self::NextCharacter,
            parley::layout::Affinity::Upstream => Self::PreviousCharacter,
        }
    }
}

#[derive(Default)]
pub(super) struct LayoutOptions {
    pub(super) max_width: Option<LogicalLength>,
    pub(super) max_height: Option<LogicalLength>,
    /// Maximum number of visible lines across all paragraphs.
    pub(super) max_lines: Option<usize>,
    /// `None` when only the size is needed, which doesn't depend on the alignment.
    pub(super) horizontal_align: Option<TextHorizontalAlignment>,
    pub(super) vertical_align: TextVerticalAlignment,
    pub(super) text_overflow: TextOverflow,
}

impl LayoutOptions {
    pub(super) fn new_from_textinput(
        text_input: Pin<&crate::items::TextInput>,
        max_width: Option<LogicalLength>,
        max_height: Option<LogicalLength>,
    ) -> Self {
        Self {
            max_width,
            max_height,
            max_lines: None,
            horizontal_align: Some(text_input.horizontal_alignment()),
            vertical_align: text_input.vertical_alignment(),
            text_overflow: TextOverflow::Clip,
        }
    }
}

/// The inputs the line breaking and its derived metrics depend on. Two [`layout`] calls with
/// equal inputs produce identical breaking for the same shaped paragraphs, so a matching
/// [`RetainedLineBreaking`] lets [`layout`] skip re-breaking every paragraph. Deliberately absent:
/// `max_height` and the vertical alignment, which only feed the per-call `y_offset` and the
/// height-based elision cut, both computed on the [`Layout`] itself.
#[derive(Clone, Copy, PartialEq)]
struct LineBreakingInputs {
    max_physical_width: Option<PhysicalLength>,
    /// The alignment as parley receives it, so `Start` and `Left` don't spuriously differ.
    alignment: Option<parley::Alignment>,
    max_lines: Option<usize>,
    text_overflow: TextOverflow,
}

impl LineBreakingInputs {
    fn new(options: &LayoutOptions, max_physical_width: Option<PhysicalLength>) -> Self {
        Self {
            max_physical_width,
            alignment: options.horizontal_align.map(|align| match align {
                TextHorizontalAlignment::Start | TextHorizontalAlignment::Left => {
                    parley::Alignment::Left
                }
                TextHorizontalAlignment::Center => parley::Alignment::Center,
                TextHorizontalAlignment::End | TextHorizontalAlignment::Right => {
                    parley::Alignment::Right
                }
            }),
            max_lines: options.max_lines,
            text_overflow: options.text_overflow,
        }
    }
}

/// What a full [`layout`] pass computed, retained in the cache entry alongside the shaped
/// paragraphs. The parley layouts already hold their broken lines and every `TextParagraph::y`
/// its position, so together with these metrics the next [`layout`] call with equal
/// [`LineBreakingInputs`] has nothing left to do.
pub(super) struct RetainedLineBreaking {
    inputs: LineBreakingInputs,
    line_limit_cut: Option<(usize, usize)>,
    max_width: PhysicalLength,
    height: PhysicalLength,
    elision_info: Option<ElisionInfo>,
}

/// Where vertical alignment puts the text within the box. Per call, not retained: it depends on
/// `max_height`, which changes freely (e.g. during a resize) without affecting the breaking.
fn vertical_offset(
    max_physical_height: Option<PhysicalLength>,
    vertical_align: TextVerticalAlignment,
    height: PhysicalLength,
) -> PhysicalLength {
    match (max_physical_height, vertical_align) {
        (Some(max_height), TextVerticalAlignment::Center) => (max_height - height) / 2.0,
        (Some(max_height), TextVerticalAlignment::Bottom) => max_height - height,
        (None, _) | (Some(_), TextVerticalAlignment::Top) => PhysicalLength::new(0.0),
    }
}

pub(super) fn layout(
    layout_builder: &LayoutWithoutLineBreaksBuilder,
    font_context: &mut FontContext,
    mut paragraphs: Vec<TextParagraph>,
    scale_factor: ScaleFactor,
    options: LayoutOptions,
    line_breaking: Option<RetainedLineBreaking>,
) -> Layout {
    let max_physical_width = options.max_width.map(|max_width| max_width * scale_factor);
    let max_physical_height = options.max_height.map(|max_height| max_height * scale_factor);

    let inputs = LineBreakingInputs::new(&options, max_physical_width);
    let quote_step = layout_builder.quote_step();
    if let Some(line_breaking) =
        line_breaking.filter(|line_breaking| line_breaking.inputs == inputs)
    {
        let kept_lines = kept_lines(&paragraphs, &options, max_physical_height);
        return Layout {
            y_offset: vertical_offset(
                max_physical_height,
                options.vertical_align,
                kept_lines.as_ref().map_or(line_breaking.height, |kept| kept.height),
            ),
            kept_lines,
            paragraphs,
            max_width: line_breaking.max_width,
            height: line_breaking.height,
            max_physical_height,
            elision_info: line_breaking.elision_info,
            line_limit_cut: line_breaking.line_limit_cut,
            line_breaking_inputs: inputs,
            broke_lines: false,
            quote_step,
        };
    }

    // Returned None if failed to get the ellipsis glyph for some rare reason.
    let get_ellipsis_glyph = |font_context: &mut FontContext| {
        let mut layout = layout_builder.build(font_context, "…", None, None);
        layout.break_all_lines(None);
        let line = layout.lines().next()?;
        let item = line.items().next()?;
        let run = match item {
            parley::layout::PositionedLayoutItem::GlyphRun(run) => Some(run),
            _ => return None,
        }?;
        let glyph = run.positioned_glyphs().next()?;
        Some((glyph, run.run().font().clone()))
    };

    let elision_info = if let (
        TextOverflow::Elide | TextOverflow::ElideStart | TextOverflow::ElideMiddle,
        Some(max_physical_width),
    ) = (options.text_overflow, max_physical_width)
    {
        get_ellipsis_glyph(font_context).map(|(ellipsis_glyph, font_for_ellipsis_glyph)| {
            ElisionInfo { ellipsis_glyph, font_for_ellipsis_glyph, max_physical_width }
        })
    } else {
        None
    };

    // Without wrapping, parley only uses the width to align the lines,
    // and left-aligned left-to-right lines don't move.
    let width_aligns_only = layout_builder.text_wrap == TextWrap::NoWrap
        && matches!(inputs.alignment, None | Some(parley::Alignment::Left));
    let mut para_y = 0.0;
    for para in paragraphs.iter_mut() {
        let max_width = if width_aligns_only && !para.layout.is_rtl() {
            None
        } else {
            max_physical_width.map(|width| (width - para.x(quote_step)).max(PhysicalLength::zero()))
        };
        para.break_lines(max_width, inputs.alignment);
        para.y = PhysicalLength::new(para_y);
        para_y += para.layout.height();
    }

    let line_limit_cut = options
        .max_lines
        .filter(|_| !elides_start_or_middle(options.text_overflow))
        .and_then(|max_lines| line_limit_cut(&paragraphs, max_lines));
    let visible_paragraph_count =
        line_limit_cut.map_or(paragraphs.len(), |(last_paragraph, _)| last_paragraph + 1);

    let max_width = paragraphs
        .iter()
        .take(visible_paragraph_count)
        .enumerate()
        .map(|(paragraph_index, p)| {
            // The max width is used for the ellipsis computation when eliding text. We *want* to exclude whitespace
            // for that, but we can't at the glyph run level, so the glyph runs always *do* include whitespace glyphs,
            // and as such we must also accept the full width here including trailing whitespace, otherwise text with
            // trailing whitespace will assigned a smaller width for rendering and thus the ellipsis will be placed.
            let width = match line_limit_cut {
                // In the paragraph where the line limit lands, only the kept lines count towards
                // the width; `full_width()` would also span the dropped lines below the cut. Per
                // line, mirror parley's `full_width` formula (Slint doesn't use indentation).
                Some((last_paragraph, last_line)) if paragraph_index == last_paragraph => p
                    .layout
                    .lines()
                    .take(last_line + 1)
                    .map(|line| {
                        let metrics = line.metrics();
                        PhysicalLength::new(metrics.inline_min_coord + metrics.advance)
                    })
                    .fold(PhysicalLength::zero(), PhysicalLength::max),
                _ => PhysicalLength::new(p.layout.full_width()),
            };
            p.x(quote_step) + width
        })
        .fold(PhysicalLength::zero(), PhysicalLength::max);
    // With an active line limit, the height only extends to the bottom of the last kept line, so
    // that the preferred height and vertical alignment are based on what is actually shown.
    let height = match line_limit_cut {
        Some((last_paragraph, last_line)) => {
            let para = &paragraphs[last_paragraph];
            let line = para
                .layout
                .lines()
                .nth(last_line)
                .expect("line_limit_cut returns an existing line index");
            para.y + PhysicalLength::new(line.metrics().block_max_coord)
        }
        None => paragraphs
            .last()
            .map_or(PhysicalLength::zero(), |p| p.y + PhysicalLength::new(p.layout.height())),
    };

    let kept_lines = kept_lines(&paragraphs, &options, max_physical_height);
    let y_offset = vertical_offset(
        max_physical_height,
        options.vertical_align,
        kept_lines.as_ref().map_or(height, |kept| kept.height),
    );

    Layout {
        kept_lines,
        paragraphs,
        y_offset,
        elision_info,
        max_width,
        height,
        max_physical_height,
        line_limit_cut,
        line_breaking_inputs: inputs,
        broke_lines: true,
        quote_step,
    }
}

/// The size of `paragraphs` without a maximum width or line limit, as [`layout`] measures it.
/// Returns whether the lines of any paragraph had to be broken again.
pub(super) fn unconstrained_size(
    paragraphs: &mut [TextParagraph],
    quote_step: PhysicalLength,
) -> (PhysicalSize, bool) {
    let mut size = PhysicalSize::zero();
    let mut broke_lines = false;
    for paragraph in paragraphs {
        let (paragraph_size, broke) = paragraph.unconstrained_size();
        size.width = size.width.max(paragraph.x(quote_step).get() + paragraph_size.width);
        size.height += paragraph_size.height;
        broke_lines |= broke;
    }
    (size, broke_lines)
}

impl TextParagraph {
    /// Breaks and aligns the lines, unless they already are for these inputs.
    /// With no `alignment`, lines broken for any alignment serve.
    fn break_lines(
        &mut self,
        max_width: Option<PhysicalLength>,
        alignment: Option<parley::Alignment>,
    ) {
        if self.broken_for.is_some_and(|(width, broken_alignment)| {
            width == max_width && alignment.is_none_or(|alignment| alignment == broken_alignment)
        }) {
            return;
        }
        let alignment = alignment.unwrap_or(parley::Alignment::Left);
        self.layout.set_alignment(alignment, parley::AlignmentOptions::default());
        self.layout.break_all_lines(max_width.map(|width| width.get()));
        if max_width.is_none() {
            self.unconstrained_size =
                Some(PhysicalSize::new(self.layout.full_width(), self.layout.height()));
        }
        self.broken_for = Some((max_width, alignment));
    }

    /// The size of the lines when broken without a maximum width, and whether they had to be
    /// broken again.
    fn unconstrained_size(&mut self) -> (PhysicalSize, bool) {
        let broke = self.unconstrained_size.is_none();
        if broke {
            self.break_lines(None, None);
        }
        (self.unconstrained_size.unwrap_or_default(), broke)
    }
}

/// Where a `max-lines` limit cuts the text off: the (paragraph index, line index within that
/// paragraph) of the last kept line. Returns `None` when all lines fit the limit, so an active
/// cut always means that at least one line was dropped.
fn line_limit_cut(paragraphs: &[TextParagraph], max_lines: usize) -> Option<(usize, usize)> {
    let total_lines: usize = paragraphs.iter().map(|p| p.layout.lines().len()).sum();
    if total_lines <= max_lines {
        return None;
    }

    let mut seen_lines = 0;
    for (paragraph_index, para) in paragraphs.iter().enumerate() {
        let line_count = para.layout.lines().len();
        // seen_lines < max_lines holds on entry, so the cut line index can't underflow and
        // lands within this paragraph's lines.
        if seen_lines + line_count >= max_lines {
            return Some((paragraph_index, max_lines - seen_lines - 1));
        }
        seen_lines += line_count;
    }
    unreachable!("total_lines > max_lines, so the paragraph with the last kept line exists")
}

fn elides_start_or_middle(text_overflow: TextOverflow) -> bool {
    matches!(text_overflow, TextOverflow::ElideStart | TextOverflow::ElideMiddle)
}

/// Which lines `overflow: elide-start` and `overflow: elide-middle` show of a text that has too
/// many. Lines count across all paragraphs.
/// Unlike `line_limit_cut`, this depends on the height, so it isn't retained.
pub(super) struct KeptLines {
    /// How many lines are shown from the start of the text. None with `elide-start`.
    head: usize,
    /// The first line shown after the dropped ones.
    tail_start: usize,
    /// How far the lines after the dropped ones move up.
    tail_shift: PhysicalLength,
    height: PhysicalLength,
}

/// Chooses the lines to show with `overflow: elide-start` and `overflow: elide-middle`.
/// Returns `None` when all lines fit. At least one line is kept, even if it's too tall.
fn kept_lines(
    paragraphs: &[TextParagraph],
    options: &LayoutOptions,
    max_height: Option<PhysicalLength>,
) -> Option<KeptLines> {
    let LayoutOptions { text_overflow, max_lines, .. } = *options;
    if !elides_start_or_middle(text_overflow) || (max_lines.is_none() && max_height.is_none()) {
        return None;
    }
    let lines: Vec<Range<f32>> = paragraphs
        .iter()
        .flat_map(|paragraph| {
            paragraph.layout.lines().map(move |line| {
                let metrics = line.metrics();
                paragraph.y.get() + metrics.block_min_coord
                    ..paragraph.y.get() + metrics.block_max_coord
            })
        })
        .collect();
    let fits = |line_count: usize, height: f32| {
        max_lines.is_none_or(|max_lines| line_count <= max_lines)
            && max_height.is_none_or(|max_height| line_fits_height(height, max_height))
    };
    let (first, last) = (lines.first()?, lines.last()?);
    if fits(lines.len(), last.end - first.start) {
        return None;
    }

    let (mut head, mut tail) = (0, 0);
    let mut height = 0.;
    while head + tail < lines.len() {
        // `elide-middle` keeps as many lines of both ends, and one more of the start for an odd
        // number.
        let take_head = text_overflow == TextOverflow::ElideMiddle && head == tail;
        let line = if take_head { &lines[head] } else { &lines[lines.len() - 1 - tail] };
        let new_height = height + (line.end - line.start);
        if head + tail > 0 && !fits(head + tail + 1, new_height) {
            break;
        }
        height = new_height;
        if take_head {
            head += 1;
        } else {
            tail += 1;
        }
    }
    let tail_start = lines.len() - tail;
    if head == tail_start {
        return None;
    }
    let head_end = head.checked_sub(1).map_or(first.start, |line| lines[line].end);
    let tail_shift = lines.get(tail_start).map_or(0., |line| line.start - head_end);
    Some(KeptLines {
        head,
        tail_start,
        tail_shift: PhysicalLength::new(tail_shift),
        height: PhysicalLength::new(height),
    })
}

struct ElisionInfo {
    ellipsis_glyph: parley::layout::Glyph,
    font_for_ellipsis_glyph: parley::FontData,
    max_physical_width: PhysicalLength,
}

/// Whether a line whose bottom edge is at `block_max_coord` fits within `max_physical_height`,
/// rounding the height up so a sub-pixel overflow still counts as fitting.
fn line_fits_height(block_max_coord: f32, max_physical_height: PhysicalLength) -> bool {
    max_physical_height.get().ceil() >= block_max_coord
}

/// Where `overflow: elide` cuts text off, computed across all paragraphs (each explicit `\n`
/// produces one paragraph). See [`Layout::elision_extent`].
#[derive(Clone, Copy)]
pub(super) struct ElisionCut {
    /// Paragraph holding the last kept line.
    pub(super) last_paragraph: usize,
    /// Last kept line within `last_paragraph`.
    pub(super) last_line: usize,
    /// A line below the kept one was dropped for the height, so the kept line shows an ellipsis.
    pub(super) needs_ellipsis: bool,
}

/// The lines of a paragraph that are drawn together.
pub(super) struct DrawnLines {
    pub(super) first: usize,
    pub(super) last: usize,
    /// The line that shows an ellipsis even if it fits the width, because of lines dropped next
    /// to it.
    pub(super) ellipsis_line: Option<usize>,
    /// How far the lines move up, because of lines dropped above them.
    pub(super) shift: PhysicalLength,
}

pub(super) struct Layout {
    pub(super) paragraphs: Vec<TextParagraph>,
    /// Set when `overflow: elide-start` or `overflow: elide-middle` drops lines.
    pub(super) kept_lines: Option<KeptLines>,
    pub(super) y_offset: PhysicalLength,
    pub(super) max_width: PhysicalLength,
    pub(super) height: PhysicalLength,
    max_physical_height: Option<PhysicalLength>,
    elision_info: Option<ElisionInfo>,
    /// Where an active `max-lines` limit drops lines, in the same coordinates as [`ElisionCut`]:
    /// the (paragraph index, line index) of the last kept line. See [`line_limit_cut`].
    pub(super) line_limit_cut: Option<(usize, usize)>,
    /// What the paragraphs' lines are currently broken for; travels back into the cache entry.
    line_breaking_inputs: LineBreakingInputs,
    /// Whether this layout ran the full breaking pass rather than reusing a [`RetainedLineBreaking`].
    /// Read by the `layout_miss_count` test counter.
    pub(super) broke_lines: bool,
    /// The x offset of one block quote level. See [`TextParagraph::x`].
    pub(super) quote_step: PhysicalLength,
}

impl Layout {
    /// Takes the layout apart into what the cache entry retains: the paragraphs (holding their
    /// broken lines and y positions) and the [`RetainedLineBreaking`] that lets the next [`layout`] call
    /// with equal inputs skip the breaking.
    pub(super) fn dismantle(self) -> (Vec<TextParagraph>, RetainedLineBreaking) {
        (
            self.paragraphs,
            RetainedLineBreaking {
                inputs: self.line_breaking_inputs,
                line_limit_cut: self.line_limit_cut,
                max_width: self.max_width,
                height: self.height,
                elision_info: self.elision_info,
            },
        )
    }
}

impl Layout {
    /// Whether an ellipsis may be placed.
    pub(super) fn is_eliding(&self) -> bool {
        self.elision_info.is_some()
    }

    /// The paragraphs that have at least one line to show. Only differs from `paragraphs` when a
    /// `max-lines` limit drops lines: paragraphs entirely below the cut don't take part in
    /// hit-testing or selection.
    pub(super) fn visible_paragraphs(&self) -> &[TextParagraph] {
        match self.line_limit_cut {
            Some((last_paragraph, _)) => &self.paragraphs[..=last_paragraph],
            None => &self.paragraphs,
        }
    }

    /// True when an active line limit dropped lines and `y` (in item coordinates) falls below
    /// the last kept line, i.e. into the item region where the dropped lines would have been.
    /// Nothing is shown there, so nothing there should hit-test. With an active cut, `height`
    /// is the bottom of the last kept line.
    pub(super) fn below_line_limit(&self, y: PhysicalLength) -> bool {
        self.line_limit_cut.is_some() && y >= self.y_offset + self.height
    }

    /// The last line to draw, combining the height-based elision cut with the `max-lines` limit:
    /// whichever cuts earlier wins. Unlike the elision cut, the line limit also applies with
    /// `overflow: clip` -- just without the ellipsis.
    pub(super) fn visible_extent(&self) -> Option<ElisionCut> {
        let line_limit_cut = self.line_limit_cut.map(|(last_paragraph, last_line)| ElisionCut {
            last_paragraph,
            last_line,
            // The cut only exists when lines were dropped below it, so when eliding, the last
            // kept line always signals the truncation.
            needs_ellipsis: self.elision_info.is_some(),
        });
        match (self.elision_extent(), line_limit_cut) {
            (Some(elision), Some(line_limit)) => {
                Some(core::cmp::min_by_key(elision, line_limit, |cut| {
                    (cut.last_paragraph, cut.last_line)
                }))
            }
            (elision, line_limit) => elision.or(line_limit),
        }
    }

    /// The lines to draw of the paragraph whose first line is `first_line`, of the kept lines
    /// before the dropped ones, or of those after them if `after_dropped` is set.
    pub(super) fn drawn_kept_lines(
        &self,
        kept: &KeptLines,
        after_dropped: bool,
        first_line: usize,
        line_count: usize,
    ) -> Option<DrawnLines> {
        let lines = if after_dropped { kept.tail_start..usize::MAX } else { 0..kept.head };
        let first = lines.start.max(first_line);
        let end = lines.end.min(first_line + line_count);
        if first >= end {
            return None;
        }
        // The ellipsis takes the place of the dropped lines: at the start of the first line after
        // them, or at the end of the last line before them.
        let ellipsis_line = if kept.head == 0 { kept.tail_start } else { kept.head - 1 };
        Some(DrawnLines {
            first: first - first_line,
            last: end - 1 - first_line,
            ellipsis_line: (first..end)
                .contains(&ellipsis_line)
                .then(|| ellipsis_line - first_line),
            shift: if after_dropped { kept.tail_shift } else { PhysicalLength::zero() },
        })
    }

    /// Returns true if the very first line is taller than the available height, meaning the
    /// vertical line dropping used for `overflow: elide` would discard it and render nothing.
    /// In that case the caller keeps drawing the first line but applies a hard pixel clip to
    /// trim its vertical overflow, so it is shown (clipped) rather than disappearing entirely.
    pub(super) fn first_line_exceeds_height(&self) -> bool {
        let Some(max_physical_height) = self.max_physical_height else {
            return false;
        };
        if let Some(kept) = &self.kept_lines {
            return !line_fits_height(kept.height.get(), max_physical_height);
        }
        self.paragraphs.first().and_then(|paragraph| paragraph.layout.lines().next()).is_some_and(
            |line| !line_fits_height(line.metrics().block_max_coord, max_physical_height),
        )
    }

    /// Whether a line of `paragraph` (with the metrics block range `block_min`..`block_max` in the
    /// paragraph's local coordinates) falls within the box for `overflow: elide` with a height
    /// limit. Accounts for vertical alignment via `y_offset`, which is negative for bottom/center
    /// alignment. Without a height limit, or when not eliding, every line counts as within the box.
    pub(super) fn paragraph_line_within_box(
        &self,
        paragraph: &TextParagraph,
        block_min: f32,
        block_max: f32,
    ) -> bool {
        match self.max_physical_height {
            // `kept_lines` drops the lines that don't fit.
            _ if elides_start_or_middle(self.line_breaking_inputs.text_overflow) => true,
            Some(max_physical_height) if self.elision_info.is_some() => {
                let para_y = self.y_offset + paragraph.y;
                // `line_fits_height` rounds the bottom up by a pixel; allow the same slack at the
                // top so a line sitting right on the box edge isn't dropped to a rounding error.
                line_fits_height(para_y.get() + block_max, max_physical_height)
                    && para_y.get() + block_min >= -0.5
            }
            _ => true,
        }
    }

    /// For `overflow: elide` with a height limit, work out the last line to keep across all
    /// paragraphs. Explicit `\n` line breaks each produce a paragraph, and they have to elide as a
    /// single block: lines below the box are dropped and the ellipsis goes on the last visible
    /// line. Returns `None` when there is no height limit or elision (draw everything). When
    /// nothing fits at all the very first line is kept (#12197) so the text never vanishes
    /// entirely; `draw_text` then clips its vertical overflow.
    fn elision_extent(&self) -> Option<ElisionCut> {
        self.max_physical_height?;
        self.elision_info.as_ref()?;
        if elides_start_or_middle(self.line_breaking_inputs.text_overflow) {
            return None;
        }

        // The deepest line still within the box, scanning paragraphs and their lines from the
        // bottom up. Bottom/center alignment clips lines off the top, so the visible block can
        // start partway down, but its last line is always the lowest one that fits.
        let last_within_box = self.paragraphs.iter().enumerate().rev().find_map(|(pi, para)| {
            para.layout
                .lines()
                .enumerate()
                .rev()
                .find(|(_, line)| {
                    let m = line.metrics();
                    self.paragraph_line_within_box(para, m.block_min_coord, m.block_max_coord)
                })
                .map(|(li, _)| (pi, li))
        });

        // The very last line in document order, used to tell whether anything was dropped below
        // the kept line (and so whether an ellipsis is needed).
        let final_line = self
            .paragraphs
            .iter()
            .enumerate()
            .rev()
            .find_map(|(pi, para)| para.layout.lines().len().checked_sub(1).map(|li| (pi, li)));

        let (last_paragraph, last_line) = last_within_box.unwrap_or((0, 0));
        let needs_ellipsis =
            final_line.is_some_and(|final_line| final_line != (last_paragraph, last_line));
        Some(ElisionCut { last_paragraph, last_line, needs_ellipsis })
    }

    /// Returns the last paragraph starting at or before the given byte offset. An offset in the
    /// gap between two paragraph ranges (between a '\r' and its '\n') thus maps to the preceding
    /// paragraph; callers have to clamp their local offset to the paragraph's range.
    fn paragraph_by_byte_offset(&self, byte_offset: usize) -> Option<&TextParagraph> {
        self.visible_paragraphs().iter().take_while(|p| p.range.start <= byte_offset).last()
    }

    pub(super) fn paragraph_by_y(&self, y: PhysicalLength) -> Option<&TextParagraph> {
        // Positions on lines dropped by `max-lines` (within the cut paragraph, when the item is
        // taller than the visible text) don't hit-test: nothing is rendered there.
        if self.below_line_limit(y) {
            return None;
        }

        // Adjust for vertical alignment
        let y = y - self.y_offset;

        if y < PhysicalLength::zero() {
            return self.visible_paragraphs().first();
        }

        let idx = self.visible_paragraphs().binary_search_by(|paragraph| {
            if y < paragraph.y {
                core::cmp::Ordering::Greater
            } else if y >= paragraph.y + PhysicalLength::new(paragraph.layout.height()) {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Equal
            }
        });

        match idx {
            Ok(i) => self.visible_paragraphs().get(i),
            Err(_) => self.visible_paragraphs().last(),
        }
    }

    pub(super) fn byte_offset_from_point(
        &self,
        pos: PhysicalPoint,
    ) -> (usize, crate::items::TextCursorAffinity) {
        let Some(paragraph) = self.paragraph_by_y(pos.y_length()) else {
            // Below the lines a `max-lines` limit kept: the end of the last kept line, as a
            // drag past the text's end lands on its last character.
            let end = self.line_limit_cut.and_then(|(last_paragraph, last_line)| {
                let paragraph = self.paragraphs.get(last_paragraph)?;
                let line = paragraph.layout.lines().nth(last_line)?;
                Some(paragraph.range.start + line.text_range().end.min(paragraph.range.len()))
            });
            return (end.unwrap_or(0), crate::items::TextCursorAffinity::PreviousCharacter);
        };
        let cursor = parley::editing::Cursor::from_point(
            &paragraph.layout,
            pos.x - paragraph.x(self.quote_step).get(),
            (pos.y_length() - self.y_offset - paragraph.y).get(),
        );
        (paragraph.range.start + cursor.index(), cursor.affinity().into())
    }

    pub(super) fn cursor_rect_for_byte_offset(
        &self,
        byte_offset: usize,
        affinity: crate::items::TextCursorAffinity,
        cursor_width: PhysicalLength,
    ) -> PhysicalRect {
        let Some(paragraph) = self.paragraph_by_byte_offset(byte_offset) else {
            return PhysicalRect::new(PhysicalPoint::default(), PhysicalSize::new(1.0, 1.0));
        };

        let local_offset = (byte_offset - paragraph.range.start).min(paragraph.range.len());
        let cursor = parley::editing::Cursor::from_byte_index(
            &paragraph.layout,
            local_offset,
            affinity.into(),
        );
        let rect = cursor.geometry(&paragraph.layout, cursor_width.get());

        PhysicalRect::new(
            PhysicalPoint::from_lengths(
                PhysicalLength::new(rect.x0 as _) + paragraph.x(self.quote_step),
                PhysicalLength::new(rect.y0 as _) + self.y_offset + paragraph.y,
            ),
            PhysicalSize::new(rect.width() as _, rect.height() as _),
        )
    }

    /// Decides where `line`, the last line drawn, is cut and where its ellipsis goes.
    /// Returns `None` when the line is drawn whole.
    pub(super) fn line_elision(
        &self,
        line: &parley::layout::Line<Brush>,
        // parley right-aligns an overflowing right-to-left line whatever the alignment,
        // so it overflows on the left.
        is_rtl: bool,
        // When set, place an ellipsis even if the line fits the width. Used when the lines next to
        // it were dropped, so that it signals the vertical truncation.
        force_elision: bool,
        paragraph_x: PhysicalLength,
    ) -> Option<LineElision> {
        let info = self.elision_info.as_ref()?;
        let ellipsis_advance = info.ellipsis_glyph.advance;
        let max_width = (info.max_physical_width - paragraph_x).get();

        // parley hangs the trailing whitespace past the line's end edge, which is the left one for
        // right-to-left text. Trailing spaces (e.g. left at a word-wrap break) neither overflow
        // nor push the ellipsis away from the text.
        let metrics = line.metrics();
        let hanging_advance = if self.line_breaking_inputs.text_overflow == TextOverflow::Elide {
            metrics.hanging_advance
        } else {
            metrics.hanging_advance.max(trailing_spaces_advance(line, is_rtl))
        };
        let line_left = metrics.inline_min_coord + metrics.offset;
        let (content_left, content_right) = if is_rtl {
            (line_left + hanging_advance, line_left + metrics.advance)
        } else {
            (line_left, line_left + metrics.advance - hanging_advance)
        };
        let overflows = if is_rtl {
            content_left.ceil() < 0.
        } else {
            content_right.floor() > max_width.ceil()
        };
        if !overflows && !force_elision {
            return None;
        }

        let cut = GlyphCut { is_rtl, ellipsis_advance, max_width };
        let runs = || glyph_runs(line);
        let elide_start_or_middle = match self.line_breaking_inputs.text_overflow {
            TextOverflow::ElideStart => true,
            // The lines dropped from the middle of the text are below this one.
            TextOverflow::ElideMiddle => overflows,
            _ => false,
        };
        // positioned_glyphs() yields a run's glyphs in visual order, left to right, and the runs
        // come in visual order too, so the first kept (or cut) glyph decides where the ellipsis
        // goes. The ellipsis belongs to the run of the text it follows: right of it for
        // right-to-left text, left of it otherwise.
        let (cut, ellipsis_x, ellipsis_run) = if elide_start_or_middle {
            let content = content_left..content_right;
            let (kept, ellipsis_x, ellipsis_run) =
                self.cut_start_or_middle(line, is_rtl, content, ellipsis_advance, max_width)?;
            (LineCut::StartOrMiddle(kept), ellipsis_x, ellipsis_run)
        } else if is_rtl {
            let ellipsis_end = runs()
                .find_map(|run| run.positioned_glyphs().find(|glyph| cut.keeps(glyph)))
                .map_or(content_right, |glyph| glyph.x)
                .max(content_left);
            let run = runs().position(|run| run.offset() + run.advance() > ellipsis_end);
            let run = run.unwrap_or(runs().count().saturating_sub(1));
            (LineCut::End(cut), ellipsis_end - ellipsis_advance, run)
        } else {
            let ellipsis_start = runs()
                .find_map(|run| run.positioned_glyphs().find(|glyph| !cut.keeps(glyph)))
                .map_or(content_right, |glyph| glyph.x)
                .min(content_right);
            let run = runs().take_while(|run| run.offset() < ellipsis_start).count();
            (LineCut::End(cut), ellipsis_start, run.saturating_sub(1))
        };
        let run = runs().nth(ellipsis_run)?;

        let mut ellipsis_glyph = info.ellipsis_glyph;
        ellipsis_glyph.x = ellipsis_x;
        // The ellipsis glyph comes from a standalone layout; place it on this run's baseline so it
        // lands on the right line (not just the first one).
        ellipsis_glyph.y = run.baseline();
        let font_size = PhysicalLength::new(run.run().font_size());
        Some(LineElision {
            cut,
            ellipsis_run,
            ellipsis: (ellipsis_glyph, info.font_for_ellipsis_glyph.clone(), font_size),
        })
    }

    /// Cuts `line`, whose text spans `content` and has to give way to an ellipsis, for
    /// `overflow: elide-start` and `overflow: elide-middle`.
    /// Returns the glyphs to keep, and the x position of the ellipsis with the index of the glyph
    /// run that draws it.
    ///
    /// Like the cut at the end, this works on the line in visual order.
    /// The kept glyphs aren't shaped again, so letters keep the joined form they have in the whole
    /// text.
    fn cut_start_or_middle(
        &self,
        line: &parley::layout::Line<Brush>,
        is_rtl: bool,
        content: Range<f32>,
        ellipsis_advance: f32,
        max_width: f32,
    ) -> Option<(KeptSides, f32, usize)> {
        // Where the line can be cut, from left to right: the x position, and the index within the
        // line of the glyph that follows.
        let metrics = line.metrics();
        let mut edge = (metrics.inline_min_coord + metrics.offset, 0);
        let mut edges = alloc::vec![edge];
        for cluster in line.runs().flat_map(|run| run.visual_clusters()) {
            edge.0 += cluster.advance();
            edge.1 += cluster.glyphs().count();
            // The graphemes of a ligature share its glyphs. Those after the first one are to the
            // right of it in left-to-right runs, and to the left of it in right-to-left runs.
            if !cluster.is_ligature_continuation() {
                edges.push(edge);
            } else if !cluster.is_rtl() {
                edges.pop();
                edges.push(edge);
            }
        }
        // Leave out the trailing whitespace. The tolerance is for the rounding of long sums.
        let first = edges.partition_point(|(x, _)| *x < content.start - 0.5);
        let end = edges.partition_point(|(x, _)| *x <= content.end + 0.5);
        let edges = edges.get(first..end)?;
        let (content_start, content_end) = (*edges.first()?, *edges.last()?);

        let (left, right) = crate::textlayout::kept_clusters(
            edges.windows(2).map(|edges| edges[1].0 - edges[0].0),
            max_width - ellipsis_advance,
            self.line_breaking_inputs.text_overflow,
            is_rtl,
        );
        let left_end = edges[left];
        let right_start = edges[edges.len() - 1 - right];

        // Align what is left like parley aligns a line that fits.
        let left_width = left_end.0 - content_start.0;
        let width = left_width + ellipsis_advance + (content_end.0 - right_start.0);
        let free_width = (max_width - width).max(0.);
        let left_x = match self.line_breaking_inputs.alignment {
            Some(parley::Alignment::Center) => free_width / 2.,
            Some(parley::Alignment::Right) => free_width,
            _ => 0.,
        };
        let ellipsis_x = left_x + left_width;

        let glyph_position = |mut index: usize| {
            let mut run_index = 0;
            for run in glyph_runs(line) {
                let glyph_count = run.glyphs().count();
                if index < glyph_count {
                    break;
                }
                index -= glyph_count;
                run_index += 1;
            }
            (run_index, index)
        };
        let kept = KeptSides {
            left: glyph_position(content_start.1)..glyph_position(left_end.1),
            left_shift: left_x - content_start.0,
            right: glyph_position(right_start.1)..glyph_position(content_end.1),
            right_shift: ellipsis_x + ellipsis_advance - right_start.0,
        };
        // The ellipsis belongs to the run of the text on its left, or else of that on its right.
        let neighbor = match (left, right) {
            (0, 0) => content_start.1,
            (0, _) => right_start.1,
            _ => left_end.1.saturating_sub(1),
        };
        Some((kept, ellipsis_x, glyph_position(neighbor).0))
    }
}

/// The width of the spaces at the end of `line`, which is its left edge for right-to-left text.
/// Unlike parley's `hanging_advance`, it includes them when wrapping is off.
fn trailing_spaces_advance(line: &parley::layout::Line<Brush>, is_rtl: bool) -> f32 {
    let mut width = 0.;
    for cluster in line.runs().flat_map(|run| run.visual_clusters()) {
        if cluster.is_space_or_nbsp() {
            width += cluster.advance();
        } else if is_rtl {
            break;
        } else {
            width = 0.;
        }
    }
    width
}

fn glyph_runs<'a>(
    line: &parley::layout::Line<'a, Brush>,
) -> impl Iterator<Item = parley::layout::GlyphRun<'a, Brush>> + use<'a> {
    line.items().filter_map(|item| match item {
        parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
        parley::PositionedLayoutItem::InlineBox(_) => None,
    })
}

/// How the last line of an elided layout is cut. See [`Layout::line_elision`].
pub(super) struct LineElision {
    cut: LineCut,
    /// Index of the glyph run, among the line's glyph runs, that draws the ellipsis.
    ellipsis_run: usize,
    ellipsis: (parley::layout::Glyph, parley::FontData, PhysicalLength),
}

enum LineCut {
    End(GlyphCut),
    StartOrMiddle(KeptSides),
}

/// The glyphs to keep on each side of an ellipsis at the start or in the middle of a line, and how
/// far they move.
/// A glyph's position is the index of its glyph run and its index within that run.
struct KeptSides {
    left: Range<(usize, usize)>,
    left_shift: f32,
    right: Range<(usize, usize)>,
    right_shift: f32,
}

impl KeptSides {
    /// Returns the glyph where it is to be drawn, or `None` if it is cut off.
    fn place(
        &self,
        position: (usize, usize),
        mut glyph: parley::layout::Glyph,
    ) -> Option<parley::layout::Glyph> {
        glyph.x += if self.left.contains(&position) {
            self.left_shift
        } else if self.right.contains(&position) {
            self.right_shift
        } else {
            return None;
        };
        Some(glyph)
    }
}

struct GlyphCut {
    is_rtl: bool,
    ellipsis_advance: f32,
    max_width: f32,
}

impl GlyphCut {
    /// Whether `glyph` stays clear of the ellipsis, on the side the line is cut.
    fn keeps(&self, glyph: &parley::layout::Glyph) -> bool {
        if self.is_rtl {
            glyph.x - self.ellipsis_advance >= 0.
        } else {
            glyph.x + glyph.advance + self.ellipsis_advance <= self.max_width
        }
    }
}

impl LineElision {
    /// Returns the printable glyphs of `glyph_run`, the one at `run_index`, that aren't cut off.
    pub(super) fn glyphs<'a>(
        &'a self,
        run_index: usize,
        glyph_run: &'a parley::layout::GlyphRun<Brush>,
        mut is_printable: impl FnMut(&parley::layout::Glyph) -> bool + 'a,
    ) -> impl Iterator<Item = parley::layout::Glyph> + 'a {
        let (end_cut, kept_sides) = match &self.cut {
            LineCut::End(cut) => (Some(cut), None),
            LineCut::StartOrMiddle(kept_sides) => (None, Some(kept_sides)),
        };
        glyph_run
            .positioned_glyphs()
            .skip_while(move |glyph| end_cut.is_some_and(|cut| cut.is_rtl && !cut.keeps(glyph)))
            .take_while(move |glyph| end_cut.is_none_or(|cut| cut.is_rtl || cut.keeps(glyph)))
            .enumerate()
            .filter(move |(_, glyph)| is_printable(glyph))
            .filter_map(move |(index, glyph)| match kept_sides {
                Some(kept_sides) => kept_sides.place((run_index, index), glyph),
                None => Some(glyph),
            })
    }

    /// Returns the ellipsis glyph with its font and size if the glyph run at `run_index` draws it.
    pub(super) fn ellipsis_for_run(
        &self,
        run_index: usize,
    ) -> Option<(parley::layout::Glyph, parley::FontData, PhysicalLength)> {
        (run_index == self.ellipsis_run).then(|| self.ellipsis.clone())
    }
}
