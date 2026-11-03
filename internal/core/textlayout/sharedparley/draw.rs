// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

//! Painting a [`Layout`] through a [`GlyphRenderer`]: glyph runs, decorations, inline-code
//! capsules, and the clip-based recoloring of selected glyphs.

use super::layout::ElisionCut;
use super::selection::{RunCoverage, SelectionSpan, SelectionSpans, run_coverage};
use super::shaping::{Brush, QUOTE_BAR_WIDTH_EM, QUOTE_INDENT_EM, TextParagraph};
use super::*;

/// Outline drawn around a rectangle filled via [`GlyphRenderer::fill_rectangle`].
#[derive(Clone)]
pub struct RectangleBorder<Brush> {
    pub brush: Brush,
    pub width: PhysicalLength,
}

/// Trait used for drawing text and text input elements with parley, where parley does the
/// shaping and positioning, and the renderer is responsible for drawing just the glyphs.
pub trait GlyphRenderer: crate::item_rendering::ItemRenderer {
    /// A renderer-specific type for a brush used for fill and stroke of glyphs.
    type PlatformBrush: Clone;

    /// Returns the brush to be used for filling text.
    fn platform_text_fill_brush(
        &mut self,
        brush: crate::Brush,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush>;

    /// Returns a brush that's a solid fill of the specified color.
    fn platform_brush_for_color(&mut self, color: &Color) -> Option<Self::PlatformBrush>;

    /// Returns the brush to be used for stroking text.
    fn platform_text_stroke_brush(
        &mut self,
        brush: crate::Brush,
        physical_stroke_width: f32,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush>;

    /// Snaps a selection edge for both its highlight and glyph clip.
    /// The input and result are physical x coordinates relative to the item.
    fn snap_selection_x(&self, x: f32) -> f32 {
        x.round()
    }

    /// Snaps a physical y coordinate relative to the item to the device pixel grid.
    fn snap_y(&self, y: f32) -> f32 {
        y.round()
    }

    /// Draws the glyphs provided by glyphs_it with the specified font, font_size, and brush at the
    /// given y offset. The `normalized_coords` are F2Dot14 values in fvar axis order for variable
    /// font rendering. The `synthesis` contains design-space variation settings and faux
    /// bold/italic hints from fontique.
    /// The `baseline` is the run's baseline, in the same space as the glyphs' `y`.
    fn draw_glyph_run(
        &mut self,
        font: &parley::FontData,
        font_size: PhysicalLength,
        normalized_coords: &[i16],
        synthesis: &fontique::Synthesis,
        brush: Self::PlatformBrush,
        y_offset: PhysicalLength,
        baseline: PhysicalLength,
        glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph>,
    );

    /// Convenience wrapper around `fill_rectangle` that resolves `color` to a platform
    /// brush and fills `physical_rect` with sharp corners and no outline.
    fn fill_rectangle_with_color(&mut self, physical_rect: PhysicalRect, color: Color) {
        if let Some(platform_brush) = self.platform_brush_for_color(&color) {
            self.fill_rectangle(physical_rect, platform_brush, PhysicalLength::zero(), None);
        }
    }

    /// Fills `physical_rect` with `brush`, optionally rounding the corners by `radius`
    /// and outlining it with `border`. Passing a zero `radius` produces sharp corners;
    /// passing `None` for `border` skips the outline.
    fn fill_rectangle(
        &mut self,
        physical_rect: PhysicalRect,
        brush: Self::PlatformBrush,
        radius: PhysicalLength,
        border: Option<RectangleBorder<Self::PlatformBrush>>,
    );
}

/// The vertical extent the renderer clip lets anything be drawn in, as a physical y range in the
/// current item's coordinates. A conservative superset of what is visible -- see
/// [`crate::item_rendering::ItemRenderer::get_current_clip`] -- so it is a safe bound for
/// skipping draw work, never for layout decisions.
pub(super) fn visible_band(item_renderer: &impl GlyphRenderer) -> Range<PhysicalLength> {
    let scale_factor = item_renderer.scale_factor();
    let clip = item_renderer.get_current_clip();
    let top = clip.origin.y_length() * scale_factor;
    top..(top + clip.height_length() * scale_factor)
}

/// The horizontal counterpart of [`visible_band`].
pub(super) fn visible_x_range(item_renderer: &impl GlyphRenderer) -> Range<PhysicalLength> {
    let scale_factor = item_renderer.scale_factor();
    let x_range = item_renderer.get_current_clip().x_length_range();
    (x_range.start * scale_factor)..(x_range.end * scale_factor)
}

/// Uses the text's luminance, so the window background isn't needed.
fn is_on_dark_background(default_text_color: Color) -> bool {
    let luminance = 0.299 * default_text_color.red() as f32
        + 0.587 * default_text_color.green() as f32
        + 0.114 * default_text_color.blue() as f32;
    luminance > 140.0
}

enum LineVisibility {
    Draw,
    Skip,
    Stop,
}

impl TextParagraph {
    /// Returns whether each glyph of `line` belongs to a control character, in the order its
    /// glyph runs yield them, or an empty vector when the line has no control character.
    /// Fonts have no glyph for control characters, so drawing them shows the missing-glyph box.
    pub(super) fn control_glyphs(
        &self,
        line: &parley::layout::Line<'_, Brush>,
    ) -> alloc::vec::Vec<bool> {
        let text_range = line.text_range();
        let first = self.control_characters.partition_point(|&index| index < text_range.start);
        if self.control_characters.get(first).is_none_or(|&index| index >= text_range.end) {
            return alloc::vec::Vec::new();
        }
        line.runs()
            .flat_map(|run| run.visual_clusters())
            .flat_map(|cluster| {
                let is_control =
                    self.control_characters.binary_search(&cluster.text_range().start).is_ok();
                cluster.glyphs().map(move |_| is_control)
            })
            .collect()
    }

    fn line_visibility(
        &self,
        layout: &Layout,
        index: usize,
        metrics: &parley::LineMetrics,
        para_y: PhysicalLength,
        visible_band: &Range<PhysicalLength>,
        last_drawn: usize,
    ) -> LineVisibility {
        // Stop once we are past the last kept line of the last kept paragraph.
        if index > last_drawn {
            return LineVisibility::Stop;
        }

        // Skip lines that can't reach the visible band. Ink may overhang the line's metrics
        // box (stacked diacritics, swashes), so pad by one line height on each side before
        // excluding -- the pad scales with the line itself. Lines are in block order, so the
        // first line past the band ends the walk.
        let line_height = PhysicalLength::new(metrics.block_max_coord - metrics.block_min_coord);
        if para_y + PhysicalLength::new(metrics.block_max_coord) + line_height < visible_band.start
        {
            return LineVisibility::Skip;
        }
        if para_y + PhysicalLength::new(metrics.block_min_coord) - line_height > visible_band.end {
            return LineVisibility::Stop;
        }

        // The kept line is always drawn, even when it slightly exceeds the box (#12197); other
        // lines are kept only while they fall within the box, taking vertical alignment into
        // account (bottom/center alignment clips lines off the top, not the bottom).
        if index != last_drawn
            && !layout.paragraph_line_within_box(
                self,
                metrics.block_min_coord,
                metrics.block_max_coord,
            )
        {
            return LineVisibility::Skip;
        }
        LineVisibility::Draw
    }

    /// The lines that `draw` draws, with their indices.
    pub(super) fn drawn_lines<'a>(
        &'a self,
        layout: &'a Layout,
        para_y: PhysicalLength,
        visible_band: &'a Range<PhysicalLength>,
        last_drawn: usize,
    ) -> impl Iterator<Item = (usize, parley::layout::Line<'a, Brush>)> {
        self.layout
            .lines()
            .enumerate()
            .map_while(move |(index, line)| {
                match self.line_visibility(
                    layout,
                    index,
                    line.metrics(),
                    para_y,
                    visible_band,
                    last_drawn,
                ) {
                    LineVisibility::Draw => Some(Some((index, line))),
                    LineVisibility::Skip => Some(None),
                    LineVisibility::Stop => None,
                }
            })
            .flatten()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw<R: GlyphRenderer>(
        &self,
        layout: &Layout,
        paragraph_index: usize,
        visible_extent: Option<ElisionCut>,
        visible_band: &Range<PhysicalLength>,
        // `None` when eliding.
        visible_x_range: Option<&Range<PhysicalLength>>,
        item_renderer: &mut R,
        default_fill_brush: &<R as GlyphRenderer>::PlatformBrush,
        default_stroke_brush: &Option<<R as GlyphRenderer>::PlatformBrush>,
        default_text_color: Color,
        selection: Option<&SelectionRendering<'_, R>>,
    ) {
        let para_y = layout.y_offset + self.y;

        let line_count = self.layout.lines().len();

        // For `overflow: elide` with a height limit (`overflow: clip` applies a hard pixel clip
        // instead) and for `max-lines`, `visible_extent` decides -- across all paragraphs -- the
        // last line to keep and where the vertical-truncation ellipsis goes. Translate it to this
        // paragraph. `last_drawn` is the deepest line of this paragraph that we draw; it carries
        // the horizontal ellipsis when it overflows the width. `vertical_truncation` marks the
        // single global last kept line that must also show an ellipsis when lines below it were
        // dropped.
        let (last_drawn, vertical_truncation) = match visible_extent {
            // Entirely below the kept block: drop the paragraph (don't redraw a stray first line,
            // and don't paint inline-code backgrounds under text that isn't rendered).
            Some(cut) if paragraph_index > cut.last_paragraph => return,
            // The paragraph where the cut falls: stop at the global last kept line.
            Some(cut) if paragraph_index == cut.last_paragraph => {
                (cut.last_line, cut.needs_ellipsis)
            }
            // A paragraph fully above the cut, or no cut at all: draw every line that fits
            // the box; the last visual line still elides horizontally when it is too wide.
            _ => (line_count.saturating_sub(1), false),
        };

        let x = self.x(layout.quote_step);
        let origin = PhysicalPoint::from_lengths(x, para_y);

        self.draw_inline_code_backgrounds(
            layout,
            item_renderer,
            origin,
            visible_band,
            default_text_color,
            last_drawn,
        );

        let mut drawn_extent: Option<Range<f32>> = None;
        for (index, line) in self.drawn_lines(layout, para_y, visible_band, last_drawn) {
            let metrics = line.metrics();
            let top = drawn_extent.map_or(metrics.block_min_coord, |extent| extent.start);
            drawn_extent = Some(top..metrics.block_max_coord);
            let line_height =
                PhysicalLength::new(metrics.block_max_coord - metrics.block_min_coord);
            let last_line = index == last_drawn;
            // The last drawn line should show an ellipsis if real lines below it were dropped for
            // the height, even when it fits the width.
            let vertically_truncated = last_line && vertical_truncation;
            let line_spans =
                selection.map(|selection| selection.spans.for_line(paragraph_index, index));
            // Padded for ink overhanging the advance, like the vertical filtering of lines.
            let padded_x_range = visible_x_range
                .map(|x_range| (x_range.start - x - line_height)..(x_range.end - x + line_height));
            let control_glyphs = self.control_glyphs(&line);
            let elision = last_line
                .then(|| layout.line_elision(&line, self.layout.is_rtl(), vertically_truncated, x))
                .flatten();
            let mut glyph_index = 0;
            let mut run_index = 0;
            for item in line.items() {
                match item {
                    parley::PositionedLayoutItem::GlyphRun(glyph_run) => {
                        let this_run = run_index;
                        run_index += 1;
                        let run_control_glyphs: &[bool] = if control_glyphs.is_empty() {
                            &[]
                        } else {
                            let start = glyph_index;
                            glyph_index += glyph_run.glyphs().count();
                            &control_glyphs[start..glyph_index]
                        };
                        let mut run_control_glyphs = run_control_glyphs.iter();
                        let mut is_printable = move |_: &parley::layout::Glyph| {
                            run_control_glyphs.next() != Some(&true)
                        };
                        let mut glyph_x_range = None;
                        if let Some(x_range) = &padded_x_range {
                            let run_start = PhysicalLength::new(glyph_run.offset());
                            let run_end =
                                PhysicalLength::new(glyph_run.offset() + glyph_run.advance());
                            if run_end < x_range.start || run_start > x_range.end {
                                continue;
                            }
                            if run_start < x_range.start || run_end > x_range.end {
                                glyph_x_range = Some(x_range);
                            }
                        }
                        let ellipsis = if let Some(elision) = &elision {
                            Self::draw_glyph_run_with_selection(
                                &glyph_run,
                                item_renderer,
                                default_fill_brush,
                                default_stroke_brush,
                                origin,
                                glyph_x_range,
                                &mut elision.glyphs(&glyph_run).filter(&mut is_printable),
                                selection.map(|selection| &selection.foreground),
                                line_spans.unwrap_or_default(),
                            );
                            elision.ellipsis_for_run(this_run)
                        } else {
                            Self::draw_glyph_run_with_selection(
                                &glyph_run,
                                item_renderer,
                                default_fill_brush,
                                default_stroke_brush,
                                origin,
                                glyph_x_range,
                                &mut glyph_run.positioned_glyphs().filter(&mut is_printable),
                                selection.map(|selection| &selection.foreground),
                                line_spans.unwrap_or_default(),
                            );
                            None
                        };

                        if let Some((mut ellipsis_glyph, ellipsis_font, font_size)) = ellipsis {
                            ellipsis_glyph.x += x.get();
                            let run = glyph_run.run();
                            item_renderer.draw_glyph_run(
                                &ellipsis_font,
                                font_size,
                                bytemuck::cast_slice(run.normalized_coords()),
                                // Never synthesize italic for the ellipsis itself: it's a
                                // narrow, low-value case (a punctuation-like glyph, not a
                                // language's own text) not worth the complexity of tracking a
                                // separate font/synthesis for the ellipsis's own standalone
                                // "…" layout, so it always renders upright regardless of the
                                // elided run's style.
                                &fontique::Synthesis::default(),
                                default_fill_brush.clone(),
                                para_y,
                                PhysicalLength::new(glyph_run.baseline()),
                                &mut core::iter::once(ellipsis_glyph),
                            );
                        }
                    }
                    parley::PositionedLayoutItem::InlineBox(_inline_box) => {}
                };
            }
        }

        if let Some(extent) = drawn_extent {
            self.draw_quote_bars(layout, item_renderer, para_y, extent, default_text_color);
        }
    }

    fn draw_quote_bars<R: GlyphRenderer>(
        &self,
        layout: &Layout,
        item_renderer: &mut R,
        para_y: PhysicalLength,
        extent: Range<f32>,
        default_text_color: Color,
    ) {
        // Rounded, so the bars of adjacent paragraphs meet without a seam.
        let top = (para_y.get() + extent.start).round();
        let bottom = (para_y.get() + extent.end).round();
        let color = if is_on_dark_background(default_text_color) {
            Color::from_argb_u8(112, 170, 170, 170)
        } else {
            Color::from_argb_u8(96, 128, 128, 128)
        };
        let step = layout.quote_step.get();
        let width = (step * QUOTE_BAR_WIDTH_EM / QUOTE_INDENT_EM).round().max(1.0);
        for level in 0..self.quote_depth {
            let rect = PhysicalRect::new(
                PhysicalPoint::new(step * level as f32, top),
                PhysicalSize::new(width, bottom - top),
            );
            item_renderer.fill_rectangle_with_color(rect, color);
        }
    }

    /// Paints a translucent rounded capsule under every glyph run that lies inside one of
    /// this paragraph's `Style::Code` ranges. Capsule colors are derived from the luminance
    /// of `default_text_color`, so light and dark themes both get a sensible default
    /// without any user-facing styling property.
    fn draw_inline_code_backgrounds<R: GlyphRenderer>(
        &self,
        layout: &Layout,
        item_renderer: &mut R,
        origin: PhysicalPoint,
        visible_band: &Range<PhysicalLength>,
        default_text_color: Color,
        last_drawn: usize,
    ) {
        if self.code_ranges.is_empty() {
            return;
        }

        // Neutral gray fill (low alpha) on both themes — contrast against the page
        // background carries the "this is code" cue. The border picks up the same hue
        // but a higher alpha so the rounded outline stays visible against the fill.
        let fill = Color::from_argb_u8(28, 128, 128, 128);
        let border = if is_on_dark_background(default_text_color) {
            Color::from_argb_u8(88, 170, 170, 170)
        } else {
            Color::from_argb_u8(56, 128, 128, 128)
        };
        // Border width and radius bounds are logical so that the capsule looks the
        // same at every DPI; the part of the radius derived from the capsule height
        // already scales with the (physical) font size.
        const BORDER_WIDTH: LogicalLength = LogicalLength::new(1.0);
        const MIN_RADIUS: LogicalLength = LogicalLength::new(2.0);
        const MAX_RADIUS: LogicalLength = LogicalLength::new(5.0);
        // Vertical padding above and below the cap-height / descender band, so the
        // capsule edge doesn't sit flush against tall glyphs.
        const VERTICAL_PADDING_RATIO: f32 = 0.22;

        let scale_factor = item_renderer.scale_factor();
        let border_width = BORDER_WIDTH * scale_factor;

        let mut draw_capsule = |capsule: Capsule| {
            let height = (capsule.bottom - capsule.top).max(1.0);
            let rect = PhysicalRect::new(
                PhysicalPoint::from_lengths(
                    PhysicalLength::new(origin.x + capsule.left),
                    PhysicalLength::new(capsule.top) + origin.y_length(),
                ),
                PhysicalSize::new(capsule.right - capsule.left, height),
            );
            let radius = PhysicalLength::new(height * 0.22)
                .max(MIN_RADIUS * scale_factor)
                .min(MAX_RADIUS * scale_factor);
            let Some(fill_brush) = item_renderer.platform_brush_for_color(&fill) else {
                return;
            };
            let border_brush = item_renderer
                .platform_brush_for_color(&border)
                .map(|brush| RectangleBorder { brush, width: border_width });
            item_renderer.fill_rectangle(rect, fill_brush, radius, border_brush);
        };

        for (_, line) in self.drawn_lines(layout, origin.y_length(), visible_band, last_drawn) {
            // One capsule for each piece of code on the line, though it is several runs: its
            // last character, which the padding follows, is shaped apart, and so is text in
            // a fallback font.
            let mut pending: Option<Capsule> = None;
            for item in line.items() {
                let parley::PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let run_range = run.text_range();
                if run_range.is_empty() {
                    continue;
                }
                // `Style::Code` pushes its own FontFamily + FontSize, which forces a
                // run boundary, so a code run is always fully contained in one of the
                // recorded ranges — a single containment check is enough.
                let Some(code) = self
                    .code_ranges
                    .iter()
                    .position(|cr| cr.start <= run_range.start && run_range.end <= cr.end)
                else {
                    continue;
                };

                let metrics = run.font_metrics();
                let ascent = metrics.ascent;
                let descent = metrics.descent;
                let cap_height = metrics.cap_height.unwrap_or(ascent * 0.72);

                // Center the capsule on the midpoint between cap-top and a shallow
                // approximation of the descender bottom (roughly where parens, commas
                // and dots reach). This gives equal visible padding above and below
                // for typical code text (which has caps but rarely real descenders).
                let upper_extent = cap_height;
                let lower_extent = descent * 0.4;
                let center = glyph_run.baseline() + (lower_extent - upper_extent) / 2.0;
                let inner_half_height = (upper_extent + lower_extent) / 2.0;
                let extra_padding = ascent * VERTICAL_PADDING_RATIO;
                let half_height = inner_half_height + extra_padding;

                // Padding is laid out as spacing (see `INLINE_CODE_PADDING`): the right one
                // after the code's last character, so it is in the advance of the run that
                // ends the code; the left one after the character before the code, so the
                // capsule of the run that starts the code reaches back over it. Code that
                // starts a line has no character before it there, and its padding hangs
                // outside the text. Where code wraps, the pieces meet the line's edges
                // without padding, as CSS's `box-decoration-break: slice` does. The text isn't
                // modified, so selection, hit-testing and copy/paste keep working on the
                // underlying characters.
                let advance = glyph_run.advance();
                if advance <= 0.0 {
                    continue;
                }
                let padding_left = if run_range.start == self.code_ranges[code].start {
                    run.font_size() * super::shaping::INLINE_CODE_PADDING
                } else {
                    0.0
                };
                let capsule = Capsule {
                    code,
                    left: glyph_run.offset() - padding_left,
                    right: glyph_run.offset() + advance,
                    top: center - half_height,
                    bottom: center + half_height,
                };
                pending = match pending {
                    Some(before) if before.continued_by(&capsule) => Some(before.joined(capsule)),
                    before => {
                        if let Some(before) = before {
                            draw_capsule(before);
                        }
                        Some(capsule)
                    }
                };
            }
            if let Some(last) = pending {
                draw_capsule(last);
            }
        }
    }

    /// Draws one glyph run, splitting it where the selection starts or ends inside it.
    ///
    /// The overwhelmingly common cases -- a run that is entirely selected or entirely unselected
    /// -- draw exactly once with no clip, so an enormous selection costs no more than a tiny one.
    /// Only the at most two runs per selection edge that actually straddle a boundary are drawn
    /// twice against a clip, and that is precisely where a ligature has to be cut in half.
    #[allow(clippy::too_many_arguments)]
    fn draw_glyph_run_with_selection<R: GlyphRenderer>(
        glyph_run: &parley::layout::GlyphRun<Brush>,
        item_renderer: &mut R,
        default_fill_brush: &<R as GlyphRenderer>::PlatformBrush,
        default_stroke_brush: &Option<<R as GlyphRenderer>::PlatformBrush>,
        origin: PhysicalPoint,
        // A uniform `no-wrap` line is a single run, so culling whole runs is not enough.
        visible_x_range: Option<&Range<PhysicalLength>>,
        glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph>,
        // The selection foreground, and the spans it covers on this run's line. Both empty when
        // there is no selection, which `run_coverage` reports as `Unselected`.
        selection_brush: Option<&<R as GlyphRenderer>::PlatformBrush>,
        line_spans: &[SelectionSpan],
    ) {
        let run_start = origin.x + glyph_run.offset();
        let run_x = run_start..run_start + glyph_run.advance();

        // Bidirectional text reorders glyphs within a run, so this filters rather than truncating.
        let x_range = visible_x_range.cloned();
        let mut glyphs_it = glyphs_it.filter(move |glyph| {
            x_range.as_ref().is_none_or(|x_range| {
                let start = PhysicalLength::new(glyph.x);
                let end = PhysicalLength::new(glyph.x + glyph.advance);
                end >= x_range.start && start <= x_range.end
            })
        });
        let glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph> = &mut glyphs_it;

        match run_coverage(&run_x, line_spans) {
            RunCoverage::Unselected => Self::draw_glyph_run(
                glyph_run,
                item_renderer,
                default_fill_brush,
                default_stroke_brush,
                origin,
                glyphs_it,
                None,
            ),
            RunCoverage::Full => Self::draw_glyph_run(
                glyph_run,
                item_renderer,
                default_fill_brush,
                default_stroke_brush,
                origin,
                glyphs_it,
                selection_brush,
            ),
            RunCoverage::Partial => {
                // The run has to be rasterized once per segment, so the glyphs can't stay behind
                // a one-shot iterator.
                let glyphs = glyphs_it.collect::<alloc::vec::Vec<_>>();

                // Walk the run left to right, alternating unselected and selected segments. This
                // relies on the spans being ascending in x, which [`SelectionSpans`] guarantees.
                let mut x = run_x.start;
                for span in line_spans {
                    let span_x = span.x();
                    if span_x.end <= run_x.start {
                        continue;
                    }
                    if span_x.start >= run_x.end {
                        break;
                    }
                    let start = span_x.start.max(run_x.start);
                    let end = span_x.end.min(run_x.end);
                    for (segment, brush) in [(x..start, None), (start..end, selection_brush)] {
                        Self::draw_glyph_run_segment(
                            glyph_run,
                            item_renderer,
                            default_fill_brush,
                            default_stroke_brush,
                            origin,
                            &glyphs,
                            segment,
                            brush,
                        );
                    }
                    x = end;
                }
                Self::draw_glyph_run_segment(
                    glyph_run,
                    item_renderer,
                    default_fill_brush,
                    default_stroke_brush,
                    origin,
                    &glyphs,
                    x..run_x.end,
                    None,
                );
            }
        }
    }

    /// Draws `glyphs` clipped to the horizontal band `x`, in item coordinates, so that a glyph straddling the band's
    /// edge is cut rather than recolored as a whole.
    fn draw_glyph_run_segment<R: GlyphRenderer>(
        glyph_run: &parley::layout::GlyphRun<Brush>,
        item_renderer: &mut R,
        default_fill_brush: &<R as GlyphRenderer>::PlatformBrush,
        default_stroke_brush: &Option<<R as GlyphRenderer>::PlatformBrush>,
        origin: PhysicalPoint,
        glyphs: &[parley::layout::Glyph],
        x: Range<f32>,
        override_fill_brush: Option<&<R as GlyphRenderer>::PlatformBrush>,
    ) {
        if x.end <= x.start {
            return;
        }

        item_renderer.save_state();

        // Clip horizontally only: the vertical extent stays whatever is already in effect, so
        // accents and descenders reaching outside the line box are never sheared off.
        let scale_factor = item_renderer.scale_factor();
        let current_clip = item_renderer.get_current_clip();
        let render = item_renderer.combine_clip(
            LogicalRect::new(
                LogicalPoint::from_lengths(
                    PhysicalLength::new(x.start) / scale_factor,
                    current_clip.origin.y_length(),
                ),
                LogicalSize::from_lengths(
                    PhysicalLength::new(x.end - x.start) / scale_factor,
                    current_clip.height_length(),
                ),
            ),
            LogicalBorderRadius::zero(),
        );

        if render {
            Self::draw_glyph_run(
                glyph_run,
                item_renderer,
                default_fill_brush,
                default_stroke_brush,
                origin,
                &mut glyphs.iter().cloned(),
                override_fill_brush,
            );
        }

        item_renderer.restore_state();
    }

    fn draw_glyph_run<R: GlyphRenderer>(
        glyph_run: &parley::layout::GlyphRun<Brush>,
        item_renderer: &mut R,
        default_fill_brush: &<R as GlyphRenderer>::PlatformBrush,
        default_stroke_brush: &Option<<R as GlyphRenderer>::PlatformBrush>,
        origin: PhysicalPoint,
        glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph>,
        // Forced fill for selected glyphs, overriding the run's own brush.
        override_fill_brush: Option<&<R as GlyphRenderer>::PlatformBrush>,
    ) {
        let para_y = origin.y_length();
        let mut glyphs_it = glyphs_it.map(|mut glyph| {
            glyph.x += origin.x;
            glyph
        });
        let glyphs_it: &mut dyn Iterator<Item = parley::layout::Glyph> = &mut glyphs_it;

        let run = glyph_run.run();
        let normalized_coords: &[i16] = bytemuck::cast_slice(run.normalized_coords());
        let synthesis = run.synthesis();
        let baseline = PhysicalLength::new(glyph_run.baseline());
        let brush = &glyph_run.style().brush;

        let (fill_brush, stroke_style) = match override_fill_brush {
            // Selection wins over a `Style::Color` span and over a link color: text under the
            // highlight has to stay legible against the selection background.
            Some(selection_brush) => (selection_brush.clone(), &None),
            None => match (brush.override_fill_color, brush.link_color) {
                (Some(color), _) => {
                    let Some(color_brush) = item_renderer.platform_brush_for_color(&color) else {
                        return;
                    };
                    (color_brush.clone(), &None)
                }
                (None, Some(color)) => {
                    let Some(link_brush) = item_renderer.platform_brush_for_color(&color) else {
                        return;
                    };
                    (link_brush.clone(), &None)
                }
                (None, None) => (default_fill_brush.clone(), &brush.stroke),
            },
        };

        match stroke_style {
            Some(TextStrokeStyle::Outside) => {
                let glyphs = glyphs_it.collect::<alloc::vec::Vec<_>>();

                if let Some(stroke_brush) = default_stroke_brush.clone() {
                    item_renderer.draw_glyph_run(
                        run.font(),
                        PhysicalLength::new(run.font_size()),
                        normalized_coords,
                        &synthesis,
                        stroke_brush,
                        para_y,
                        baseline,
                        &mut glyphs.iter().cloned(),
                    );
                }

                item_renderer.draw_glyph_run(
                    run.font(),
                    PhysicalLength::new(run.font_size()),
                    normalized_coords,
                    &synthesis,
                    fill_brush.clone(),
                    para_y,
                    baseline,
                    &mut glyphs.into_iter(),
                );
            }
            Some(TextStrokeStyle::Center) => {
                let glyphs = glyphs_it.collect::<alloc::vec::Vec<_>>();

                item_renderer.draw_glyph_run(
                    run.font(),
                    PhysicalLength::new(run.font_size()),
                    normalized_coords,
                    &synthesis,
                    fill_brush.clone(),
                    para_y,
                    baseline,
                    &mut glyphs.iter().cloned(),
                );

                if let Some(stroke_brush) = default_stroke_brush.clone() {
                    item_renderer.draw_glyph_run(
                        run.font(),
                        PhysicalLength::new(run.font_size()),
                        normalized_coords,
                        &synthesis,
                        stroke_brush,
                        para_y,
                        baseline,
                        &mut glyphs.into_iter(),
                    );
                }
            }
            None => {
                item_renderer.draw_glyph_run(
                    run.font(),
                    PhysicalLength::new(run.font_size()),
                    normalized_coords,
                    &synthesis,
                    fill_brush.clone(),
                    para_y,
                    baseline,
                    glyphs_it,
                );
            }
        }

        let metrics = run.font_metrics();

        // A decoration spans the whole run. Where a selection boundary cuts through it, the
        // renderer clip that cuts the glyphs cuts the rectangle too.

        if glyph_run.style().underline.is_some() {
            item_renderer.fill_rectangle(
                decoration_rect(
                    item_renderer,
                    origin,
                    glyph_run,
                    metrics.underline_offset,
                    metrics.underline_size,
                ),
                fill_brush.clone(),
                PhysicalLength::zero(),
                None,
            );
        }

        if glyph_run.style().strikethrough.is_some() {
            item_renderer.fill_rectangle(
                decoration_rect(
                    item_renderer,
                    origin,
                    glyph_run,
                    metrics.strikethrough_offset,
                    metrics.strikethrough_size,
                ),
                fill_brush,
                PhysicalLength::zero(),
                None,
            );
        }
    }
}

/// The rectangle of a decoration line across `glyph_run`, `offset` above its baseline and `size`
/// thick, for a paragraph drawn at `origin`.
///
/// The line is snapped to the pixel grid and is at least one pixel thick, like in browsers: font
/// metrics often make it thinner than a pixel, and a renderer that rounds the rectangle's edges
/// then drops it on some lines.
fn decoration_rect(
    item_renderer: &impl GlyphRenderer,
    origin: PhysicalPoint,
    glyph_run: &parley::layout::GlyphRun<Brush>,
    offset: f32,
    size: f32,
) -> PhysicalRect {
    PhysicalRect::new(
        PhysicalPoint::new(
            origin.x + glyph_run.offset(),
            item_renderer.snap_y(origin.y + glyph_run.baseline() - offset),
        ),
        PhysicalSize::new(glyph_run.advance(), size.round().max(1.)),
    )
}

impl Layout {
    pub(super) fn draw<R: GlyphRenderer>(
        &self,
        item_renderer: &mut R,
        default_fill_brush: <R as GlyphRenderer>::PlatformBrush,
        default_stroke_brush: Option<<R as GlyphRenderer>::PlatformBrush>,
        default_text_color: Color,
        selection: Option<&SelectionRendering<'_, R>>,
    ) {
        // Compute the cut once: explicit `\n` breaks produce one paragraph each, but they must
        // elide as a single block (drop lines below the box, ellipsis on the last visible one).
        let visible_extent = self.visible_extent();

        // Everything drawn below is cut to the renderer clip anyway, so lines that can't reach
        // it are skipped instead of submitted: the clip is a bounding box of everything still
        // drawable (see [`crate::item_rendering::ItemRenderer::get_current_clip`]), which makes
        // skipping what lies outside it safe under any transform. The band only filters what is
        // *drawn*; it never influences elision or `max-lines` accounting.
        let visible_band = visible_band(item_renderer);
        // The ellipsis is positioned from the overflowing run, so don't cull while eliding.
        let visible_x_range = (!self.is_eliding()).then(|| visible_x_range(item_renderer));

        // Paragraphs are stacked in order, so binary-search the first one whose box reaches the
        // band. Start one paragraph earlier and stop one past the band: glyph ink may overhang
        // its line's metrics box, and the line-level cull in [`TextParagraph::draw`] trims those
        // two edge paragraphs down to their edge lines.
        let first = self
            .paragraphs
            .partition_point(|p| {
                self.y_offset + p.y + PhysicalLength::new(p.layout.height()) < visible_band.start
            })
            .saturating_sub(1);
        let mut past_band = false;
        for (paragraph_index, paragraph) in self.paragraphs.iter().enumerate().skip(first) {
            if past_band {
                break;
            }
            past_band = self.y_offset + paragraph.y > visible_band.end;
            paragraph.draw(
                self,
                paragraph_index,
                visible_extent,
                &visible_band,
                visible_x_range.as_ref(),
                item_renderer,
                &default_fill_brush,
                &default_stroke_brush,
                default_text_color,
                selection,
            );
        }
    }

    /// Underlines the preedit, given as the `spans` it covers, in `brush`. It uses the font metrics
    /// of each glyph run the spans cross, like an `underline` style limited to the spans.
    pub(super) fn draw_preedit_underline<R: GlyphRenderer>(
        &self,
        item_renderer: &mut R,
        spans: &SelectionSpans,
        brush: &<R as GlyphRenderer>::PlatformBrush,
    ) {
        for span in &spans.0 {
            let paragraph = &self.paragraphs[span.paragraph];
            let Some(line) = paragraph.layout.get(span.line) else { continue };
            let origin = PhysicalPoint::from_lengths(
                paragraph.x(self.quote_step),
                self.y_offset + paragraph.y,
            );
            let span_x = span.x();
            for item in line.items() {
                let parley::PositionedLayoutItem::GlyphRun(glyph_run) = item else { continue };
                let metrics = glyph_run.run().font_metrics();
                let run_rect = decoration_rect(
                    item_renderer,
                    origin,
                    &glyph_run,
                    metrics.underline_offset,
                    metrics.underline_size,
                );
                let span_rect = PhysicalRect::new(
                    PhysicalPoint::new(span_x.start, run_rect.min_y()),
                    PhysicalSize::new(span_x.end - span_x.start, run_rect.height()),
                );
                if let Some(rect) = run_rect.intersection(&span_rect) {
                    item_renderer.fill_rectangle(rect, brush.clone(), PhysicalLength::zero(), None);
                }
            }
        }
    }
}

/// The capsule under a piece of inline code on one line, in the paragraph's coordinates.
#[derive(Clone, Copy)]
struct Capsule {
    /// The code's index in the paragraph's code ranges.
    code: usize,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl Capsule {
    /// Whether `next` is more of the same code, right after this in either direction.
    fn continued_by(&self, next: &Capsule) -> bool {
        const TOUCHING: f32 = 0.5;
        self.code == next.code
            && ((next.left - self.right).abs() < TOUCHING
                || (self.left - next.right).abs() < TOUCHING)
    }

    fn joined(self, other: Capsule) -> Capsule {
        Capsule {
            code: self.code,
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }
}
