//! Layout: project a block into styled runs laid out with **parley** (the
//! same engine Slint uses internally, so metrics match what Slint paints),
//! with concealed marker ranges removed from the displayed text and a
//! bidirectional source↔display byte map for caret placement and hit-testing
//! (docs/plan.md §3/§4).

use crate::doc::Selection;
use crate::model::*;
use crate::parse::parse;
use parley::fontique::{FontStyle, FontWeight};
use parley::style::{FontFamily, LineHeight, StyleProperty};
use parley::{Cursor, FontContext, Layout, LayoutContext};
use std::ops::Range;

/// Brush type used for layouts: RGBA.
pub type Brush = [u8; 4];

/// Font description for a block's base style.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub size: f32,
    pub line_height: f32,
}

impl FontSpec {
    pub fn sans(size: f32) -> Self {
        Self { family: "sans-serif".into(), size, line_height: size * 1.35 }
    }
    pub fn mono(size: f32) -> Self {
        Self { family: "monospace".into(), size, line_height: size * 1.35 }
    }
}

fn parley_family(family: &str) -> FontFamily<'static> {
    // Mirror i-slint-core's sharedparley shaping exactly: the item's family
    // name followed by FALLBACK_FAMILIES = [SystemUi, SansSerif]. Building the
    // identical list makes parley resolve the same physical font the Slint
    // Text items paint with, so caret/hit-test metrics match the painted
    // glyphs (a plain Source("sans-serif") resolves differently and the caret
    // visibly drifts on long lines).
    FontFamily::List(std::borrow::Cow::Owned(vec![
        parley::style::FontFamilyName::Named(std::borrow::Cow::Owned(family.to_string())),
        parley::style::FontFamilyName::Generic(parley::style::GenericFamily::SystemUi),
        parley::style::FontFamilyName::Generic(parley::style::GenericFamily::SansSerif),
    ]))
}

/// A laid-out block ready for painting.
#[derive(Clone)]
pub struct BlockLayout {
    pub block_index: usize,
    /// The block's source start this layout was built for. Layouts are cached
    /// CONTENT-keyed (identical blocks share an entry), so the maps below are
    /// stored BLOCK-RELATIVE and rebased via `block_start` — never assume a
    /// shared entry carries your block's absolute offsets.
    pub block_start: usize,
    /// Display text (source minus concealed ranges).
    pub display_text: String,
    /// display byte offset -> source offset RELATIVE to block start
    /// (len = display_text.len()+1)
    pub disp_to_src: Vec<usize>,
    /// source offset relative to block start -> display byte offset
    /// (len = block content len + 1)
    pub src_to_disp: Vec<usize>,
    /// Concealed source ranges, RELATIVE to block start.
    pub conceal: Vec<ByteRange>,
    pub layout: Layout<Brush>,
    /// Base font used.
    pub font: FontSpec,
    /// Computed height of the laid-out text.
    pub height: f32,
    /// Width used for wrapping.
    pub width: f32,
    /// Inline image boxes (from `![alt](url)` constructs), block-local coords.
    pub image_boxes: Vec<ImageBox>,
    /// Tables only: block-local y of each grid row (rows grow when a cell's
    /// content wraps to multiple lines). Empty for non-table blocks.
    pub table_row_y: Vec<f32>,
}

/// A laid-out inline image box.
#[derive(Clone, Debug)]
pub struct ImageBox {
    /// Display byte index the box is anchored at.
    pub disp: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub url: String,
}

impl BlockLayout {
    /// Map a global source offset to a display byte offset.
    pub fn to_disp(&self, src_off: usize, block_start: usize) -> usize {
        let rel = src_off.saturating_sub(block_start).min(self.src_to_disp.len() - 1);
        self.src_to_disp[rel]
    }

    /// Map a display byte offset to a global source offset.
    pub fn to_src(&self, disp: usize, block_start: usize) -> usize {
        let d = disp.min(self.disp_to_src.len() - 1);
        block_start + self.disp_to_src[d]
    }

    /// Caret rectangle (in block-local coordinates) for a global source offset.
    pub fn caret_rect(&self, src_off: usize, block_start: usize) -> (f32, f32, f32, f32) {
        let disp = self.to_disp(src_off, block_start);
        let cursor = Cursor::from_byte_index(&self.layout, disp, parley::Affinity::Downstream);
        let bb = cursor.geometry(&self.layout, self.width);
        (bb.x0 as f32, bb.y0 as f32, (bb.x1 - bb.x0) as f32, (bb.y1 - bb.y0) as f32)
    }

    /// Hit-test a block-local point to a global source offset.
    pub fn hit(&self, x: f32, y: f32, block_start: usize) -> usize {
        let cursor = Cursor::from_point(&self.layout, x, y);
        self.to_src(cursor.index(), block_start)
    }

    /// Visual line index containing display offset `disp`. A caret at the
    /// START of a visual line belongs to that line, not the previous one
    /// (line ranges are contiguous: line i's end == line i+1's start), so the
    /// test is half-open; only the very end of the layout falls through to the
    /// last line.
    pub fn line_index_of_disp(&self, disp: usize) -> usize {
        let nlines = self.layout.lines().count();
        for (i, line) in self.layout.lines().enumerate() {
            let r = line.text_range();
            if disp >= r.start && disp < r.end {
                return i;
            }
        }
        if disp >= self.layout.len() {
            return nlines.saturating_sub(1);
        }
        // fell between lines (shouldn't happen): last line starting at or before disp
        self.layout
            .lines()
            .enumerate()
            .rev()
            .find(|(_, l)| l.text_range().start <= disp)
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    /// Number of visual lines in this block layout.
    pub fn line_count(&self) -> usize {
        self.layout.lines().count()
    }

    /// Snap a block-relative SOURCE offset that lies inside (or at the
    /// trailing/leading edge of) a concealed run to the visible side:
    /// `forward` picks the run's end (first visible byte after a prefix,
    /// used by Home and down-moves), otherwise the run's start (last visible
    /// byte before a trailing concealed run, used by End and up-moves).
    pub fn snap_src_visible(&self, rel: usize, forward: bool) -> usize {
        for r in &self.conceal {
            if forward {
                if r.start <= rel && rel < r.end {
                    return r.end;
                }
            } else if r.start < rel && rel <= r.end {
                return r.start;
            }
        }
        rel
    }
}

/// The shared layout engine (font + layout contexts are expensive to create).
pub struct LayoutEngine {
    pub fcx: FontContext,
    pub lcx: LayoutContext<Brush>,
    /// Memoization cache keyed by block CONTENT (kind + text + width + font +
    /// caret-in-block + link-map hash), never by source position: an edit
    /// shifts the ranges of all later blocks, so a position key would re-layout
    /// the whole document on every keystroke. Identical blocks share an entry.
    cache: std::collections::HashMap<CacheKey, CacheEntry>,
    /// Cached per-cell layouts (content-keyed) for table row measurement.
    cell_cache: std::collections::HashMap<(u64, u32, u32), BlockLayout>,
    /// Monotonic tick, for cheap pruning of stale entries.
    tick: u64,
    /// Number of cache misses (real layouts built) since creation — exposed
    /// for the performance-budget tests.
    pub cache_misses: u64,
}

/// (content hash, width bits, font-size bits, caret-in-block, link-map hash)
type CacheKey = (u64, u32, u32, Option<usize>, u64);

struct CacheEntry {
    tick: u64,
    layout: BlockLayout,
}

/// Position-independent hash of a block's kind: absolute source ranges inside
/// the kind (list markers, fences, table rows…) are normalized relative to the
/// block start, because an edit elsewhere in the document shifts them without
/// changing what the block renders. Only layout-relevant data is hashed
/// (heading level, list kind + numbering, code language, table alignments…).
fn kind_hash(block: &Block) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let rs = block.range.start;
    match &block.kind {
        BlockKind::Blank => 0u8.hash(&mut h),
        BlockKind::Paragraph => 1u8.hash(&mut h),
        BlockKind::Heading { level } => {
            2u8.hash(&mut h);
            level.hash(&mut h);
        }
        BlockKind::ListItem { kind, marker, index, .. } => {
            3u8.hash(&mut h);
            kind.hash(&mut h);
            (marker.start - rs).hash(&mut h);
            marker.len().hash(&mut h);
            index.hash(&mut h);
        }
        BlockKind::CodeBlock { fenced, lang, .. } => {
            4u8.hash(&mut h);
            fenced.hash(&mut h);
            lang.hash(&mut h);
        }
        BlockKind::Table { alignments, .. } => {
            5u8.hash(&mut h);
            alignments.hash(&mut h);
        }
        BlockKind::Rule { .. } => 6u8.hash(&mut h),
        BlockKind::Html => 7u8.hash(&mut h),
        BlockKind::FootnoteDef { label } => {
            8u8.hash(&mut h);
            label.hash(&mut h);
        }
    }
    h.finish()
}

/// Build the content key for one block. Everything `build_block_layout` reads
/// outside the block's own bytes is captured here: the (position-independent)
/// kind, the block text, the layout width, the font size, whether the caret
/// sits inside the block (conceal/reveal), and the resolved link map.
fn cache_key(
    src: &str,
    parsed: &ParsedDoc,
    block_index: usize,
    block: &Block,
    width: f32,
    font: &FontSpec,
    _caret_key: Option<usize>,
) -> CacheKey {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    kind_hash(block).hash(&mut h);
    block.range.len().hash(&mut h);
    src[block.range.clone()].hash(&mut h);
    (
        h.finish(),
        width.to_bits(),
        font.size.to_bits(),
        None, // caret does not affect conceal anymore — keep it out of the key
        parsed.block_link_hash.get(block_index).copied().unwrap_or(0),
    )
}

impl LayoutEngine {
    pub fn new() -> Self {
        Self::with_font_context(FontContext::new())
    }

    /// Build the engine with an externally supplied font context. The bench
    /// passes the very font collection Slint itself renders with (via
    /// `i-slint-common::sharedfontique`), so our metrics match the painted
    /// glyphs exactly; the core stays free of any Slint dependency.
    pub fn with_font_context(fcx: FontContext) -> Self {
        Self {
            fcx,
            lcx: LayoutContext::new(),
            cache: Default::default(),
            cell_cache: Default::default(),
            tick: 0,
            cache_misses: 0,
        }
    }

    /// Drop every cached layout (used on width / font / page-mode changes,
    /// where all keys change anyway; per-block keys make this cheap to skip).
    pub fn invalidate(&mut self) {
        self.cache.clear();
        self.cell_cache.clear();
    }

    /// Lay out one block. `caret` (global source offset) controls conceal/reveal.
    pub fn layout_block(
        &mut self,
        src: &str,
        parsed: &ParsedDoc,
        block_index: usize,
        width: f32,
        font: &FontSpec,
        caret: Option<usize>,
    ) -> &BlockLayout {
        let block = &parsed.blocks[block_index];
        // Only the block containing the caret has caret-dependent conceal.
        let caret_key = caret.filter(|c| block.contains_caret(*c));
        let key = cache_key(src, parsed, block_index, block, width, font, caret_key);
        self.tick += 1;
        if !self.cache.contains_key(&key) {
            self.cache_misses += 1;
            let mut layout = build_block_layout(
                &mut self.lcx,
                &mut self.fcx,
                src,
                block,
                block_index,
                width,
                font,
                caret,
                &parsed.link_urls,
            );
            // tables: rows grow when a cell wraps — measure row heights once
            // here (cell layouts are cached, so this is cheap after the first
            // time) and patch the cached entry's height + row offsets
            if matches!(block.kind, BlockKind::Table { .. }) {
                if let Some((h, ry)) = self.table_row_geometry(src, block, width, font) {
                    layout.height = h;
                    layout.table_row_y = ry;
                }
            }
            if self.cache.len() > 40_000 {
                // bound memory: drop entries not used in the last 40k lookups
                let t = self.tick;
                self.cache.retain(|_, e| e.tick + 40_000 >= t);
            }
            self.cache.insert(key, CacheEntry { tick: self.tick, layout });
        } else {
            self.cache.get_mut(&key).unwrap().tick = self.tick;
        }
        &self.cache.get(&key).unwrap().layout
    }

    /// Cached layout of one table cell at one width (keyed by content, not
    /// position, so edits elsewhere in the table reuse it).
    pub fn cell_layout(
        &mut self,
        src: &str,
        block: &Block,
        cell: &std::ops::Range<usize>,
        width: f32,
        font: &FontSpec,
    ) -> BlockLayout {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        src[cell.clone()].hash(&mut h);
        for m in &block.markers {
            if m.range.start >= cell.start && m.range.end <= cell.end {
                m.kind.hash(&mut h);
                (m.range.start - cell.start).hash(&mut h);
                (m.range.end - cell.start).hash(&mut h);
            }
        }
        let key = (h.finish(), width.to_bits(), font.size.to_bits());
        if let Some(bl) = self.cell_cache.get(&key) {
            return bl.clone();
        }
        let cb = synth_cell_block(block, cell);
        let bl = build_block_layout(
            &mut self.lcx,
            &mut self.fcx,
            src,
            &cb,
            0,
            width.max(20.0),
            font,
            None,
            &Default::default(),
        );
        if self.cell_cache.len() > 20_000 {
            self.cell_cache.clear();
        }
        self.cell_cache.insert(key, bl.clone());
        bl
    }

    /// Measure a table block's grid: column widths (cells laid out unbounded,
    /// then clamped to `width` like the view's `clamp_columns`) and per-row y
    /// offsets / total height, where each row is as tall as its tallest cell.
    /// Cells that fit their column skip the wrapped re-layout entirely.
    fn table_row_geometry(
        &mut self,
        src: &str,
        block: &Block,
        width: f32,
        font: &FontSpec,
    ) -> Option<(f32, Vec<f32>)> {
        let grid = crate::table::parse_table(src, block)?;
        let char_w = font.size * 0.55;
        let pad = char_w * 2.0;
        let max_w = width.max(10.0);
        let ncols = grid.ncols();
        let mut col_w = vec![0f32; ncols];
        for row in &grid.rows {
            for (ci, cell) in row.iter().enumerate() {
                let l = self.cell_layout(src, block, &cell.content, 100000.0, font);
                let w = paint_runs_styled(&l, &synth_cell_block(block, &cell.content), None)
                    .iter()
                    .map(|r| r.x + r.w)
                    .fold(0.0, f32::max)
                    + l.image_boxes.iter().map(|im| im.w).fold(0.0, f32::max);
                col_w[ci] = col_w[ci].max(w + pad);
            }
        }
        // clamp_columns (same rule as the view)
        let total: f32 = col_w.iter().sum();
        if total > max_w && total > 0.0 {
            let min_w = 3.0 * char_w + pad;
            let avail = max_w - min_w * (ncols.saturating_sub(1)) as f32;
            if avail > min_w {
                let scale = avail / (total - min_w * (ncols.saturating_sub(1)) as f32);
                for w in col_w.iter_mut() {
                    *w = min_w + (*w - min_w) * scale;
                }
            } else {
                let w = (max_w / ncols as f32).max(10.0);
                for x in col_w.iter_mut() {
                    *x = w;
                }
            }
        }
        let mut row_y = Vec::with_capacity(grid.rows.len());
        let mut acc = 0.0f32;
        for row in &grid.rows {
            let mut rh = font.line_height;
            for (ci, cell) in row.iter().enumerate() {
                let cw = (col_w.get(ci).copied().unwrap_or(80.0) - pad).max(20.0);
                // unbounded width of the cell content: if it fits the column,
                // the cell keeps its unbounded height — which already accounts
                // for inline image boxes (parley grows the line for them)
                let l0 = self.cell_layout(src, block, &cell.content, 100000.0, font);
                let w0 = paint_runs_styled(&l0, &synth_cell_block(block, &cell.content), None)
                    .iter()
                    .map(|r| r.x + r.w)
                    .fold(0.0, f32::max)
                    + l0.image_boxes.iter().map(|im| im.w).fold(0.0, f32::max);
                if w0 <= cw {
                    rh = rh.max(l0.height);
                    continue;
                }
                let l = self.cell_layout(src, block, &cell.content, cw, font);
                rh = rh.max(l.height);
            }
            row_y.push(acc);
            acc += rh;
        }
        Some((acc, row_y))
    }

    /// Lay out ONE table cell's content as a mini paragraph block (inline
    /// styles applied, markers concealed), so grid painting and caret/hit
    /// mapping agree even when the cell contains styled inline markdown.
    /// Not cached: tables are small and this runs per reproject.
    pub fn with_cell<R>(
        &mut self,
        src: &str,
        block: &Block,
        cell: &std::ops::Range<usize>,
        width: f32,
        font: &FontSpec,
        f: impl FnOnce(&BlockLayout, &Block) -> R,
    ) -> R {
        let cb = synth_cell_block(block, cell);
        let bl = self.cell_layout(src, block, cell, width, font);
        f(&bl, &cb)
    }

    /// Build (uncached) the layout of a synthesized per-cell block.
    pub fn build_cell(
        &mut self,
        src: &str,
        cb: &Block,
        cell: &std::ops::Range<usize>,
        width: f32,
        font: &FontSpec,
    ) -> BlockLayout {
        build_block_layout(
            &mut self.lcx,
            &mut self.fcx,
            src,
            cb,
            0,
            width.max(20.0),
            font,
            Some(cell.start),
            &std::collections::HashMap::new(),
        )
    }

    /// Access a block's layout via a closure (avoids holding borrows).
    pub fn with_block<R>(
        &mut self,
        src: &str,
        parsed: &ParsedDoc,
        block_index: usize,
        width: f32,
        font: &FontSpec,
        caret: Option<usize>,
        f: impl FnOnce(&BlockLayout) -> R,
    ) -> R {
        self.layout_block(src, parsed, block_index, width, font, caret);
        let block = &parsed.blocks[block_index];
        let caret_key = caret.filter(|c| block.contains_caret(*c));
        let key = cache_key(src, parsed, block_index, block, width, font, caret_key);
        let bl = self.cache.get(&key).map(|e| &e.layout).expect("layout present");
        f(bl)
    }

    /// Layout all blocks in order (fills the cache; call `layout_block` to read).
    pub fn layout_all(
        &mut self,
        src: &str,
        parsed: &ParsedDoc,
        font: &FontSpec,
        caret: Option<usize>,
        width_for: &dyn Fn(&Block) -> f32,
    ) {
        for (i, b) in parsed.blocks.iter().enumerate() {
            self.layout_block(src, parsed, i, width_for(b), font, caret);
        }
    }

    /// Lay out all blocks and pass `Vec<&BlockLayout>` (in block order) to `f`.
    pub fn with_all<R>(
        &mut self,
        src: &str,
        parsed: &ParsedDoc,
        font: &FontSpec,
        caret: Option<usize>,
        width_for: &dyn Fn(&Block) -> f32,
        f: impl FnOnce(Vec<&BlockLayout>) -> R,
    ) -> R {
        self.layout_all(src, parsed, font, caret, width_for);
        let mut v: Vec<&BlockLayout> = Vec::with_capacity(parsed.blocks.len());
        for (i, b) in parsed.blocks.iter().enumerate() {
            let ck = caret.filter(|c| b.contains_caret(*c));
            let key = cache_key(src, parsed, i, b, width_for(b), font, ck);
            if let Some(e) = self.cache.get(&key) {
                v.push(&e.layout);
            }
        }
        f(v)
    }
}

/// One painted run: a slice of display text at a position, with its style.
#[derive(Clone, Debug)]
pub struct RunGeom {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Display byte range (for mapping back to source).
    pub disp_range: Range<usize>,
    pub style: Style,
    pub mono: bool,
}

/// Synthesize a mini paragraph block for one table cell: the cell's content
/// range becomes the block range, and only the inline spans/markers inside
/// the cell are kept (so `**bold**` in a cell conceals its markers and styles
/// the text, exactly like a paragraph).
pub fn synth_cell_block(block: &Block, cell: &std::ops::Range<usize>) -> Block {
    let mut cb = block.clone();
    cb.kind = BlockKind::Paragraph;
    cb.range = cell.clone();
    cb.lines = vec![cell.clone()];
    cb.inlines = block
        .inlines
        .iter()
        .filter(|sp| sp.range.start >= cell.start && sp.range.end <= cell.end)
        .cloned()
        .collect();
    cb.markers = block
        .markers
        .iter()
        .filter(|m| m.range.start >= cell.start && m.range.end <= cell.end)
        .cloned()
        .collect();
    cb
}

/// Extract paint geometry: one entry per parley run per line.
pub fn paint_runs(bl: &BlockLayout) -> Vec<RunGeom> {
    let mut out = Vec::new();
    for line in bl.layout.lines() {
        let lm = line.metrics();
        let y = lm.block_min_coord;
        let h = lm.block_max_coord - lm.block_min_coord;
        let mut x = lm.inline_min_coord;
        for run in line.runs() {
            let r = run.text_range();
            let text = bl.display_text[r.clone()].to_string();
            let w = run.advance();
            // recover the style of this run from the block's inline spans by
            // mapping the display range back to source and looking it up — the
            // caller (`paint_runs_styled`) does the precise version; here we
            // fall back to default style.
            out.push(RunGeom {
                text,
                x,
                y,
                w,
                h,
                disp_range: r,
                style: Style::default(),
                mono: bl.font.family == "monospace",
            });
            x += w;
        }
    }
    out
}

/// Like `paint_runs`, but resolves each run's style from the block's inline
/// spans (via the source map). `window` optionally restricts painting to a
/// block-relative y range (for giant blocks, so only the visible lines are
/// turned into paint runs); lines are y-ordered, so the scan stops early.
pub fn paint_runs_styled(bl: &BlockLayout, block: &Block, window: Option<(f32, f32)>) -> Vec<RunGeom> {
    let mut out = Vec::new();
    let bstart = block.range.start;
    // parley's `line.items()` splits runs into glyph runs at STYLE boundaries,
    // but every glyph run still reports its PARENT run's `text_range()` — so
    // we group each run's clusters by `style_index()` ourselves to recover
    // the sub-range each positioned glyph run actually covers (LTR order).
    use std::collections::HashMap;
    // key: (line index, run index) — a run split across lines appears once per
    // line with a different text slice, so groups must be computed per line
    let mut groups_cache: HashMap<(usize, usize), (Vec<(u16, usize, usize)>, Vec<(std::ops::Range<usize>, f32)>)> =
        HashMap::new();
    let mut cursors: HashMap<(usize, usize), usize> = HashMap::new();
    for (li, line) in bl.layout.lines().enumerate() {
        let lm = line.metrics();
        let y = lm.block_min_coord;
        let h = lm.block_max_coord - lm.block_min_coord;
        if let Some((y0, y1)) = window {
            if y + h < y0 {
                continue;
            }
            if y > y1 {
                break; // lines are y-ordered
            }
        }
        // iterate positioned items: inline image boxes are interleaved, and
        // each glyph run's `offset()` already accounts for boxes before it
        for item in line.items() {
            let gr = match item {
                parley::PositionedLayoutItem::GlyphRun(gr) => gr,
                parley::PositionedLayoutItem::InlineBox(_) => continue, // painted as images
            };
            let run = gr.run();
            let ri = (li, run.index());
            let (groups, clusters) = groups_cache.entry(ri).or_insert_with(|| {
                let clusters: Vec<(std::ops::Range<usize>, f32)> = run
                    .clusters()
                    .map(|c| (c.text_range(), c.advance()))
                    .collect();
                let mut groups: Vec<(u16, usize, usize)> = Vec::new();
                let mut cur: Option<(u16, usize, usize)> = None;
                for c in run.clusters() {
                    let si = c.style_index();
                    let tr = c.text_range();
                    match &mut cur {
                        Some(g) if g.0 == si => g.2 = tr.end,
                        _ => {
                            if let Some(g) = cur.take() {
                                groups.push(g);
                            }
                            cur = Some((si, tr.start, tr.end));
                        }
                    }
                }
                if let Some(g) = cur {
                    groups.push(g);
                }
                (groups, clusters)
            });
            let pos = cursors.entry(ri).or_insert(0);
            if *pos >= groups.len() {
                continue;
            }
            let (_, s0, e0) = groups[*pos];
            *pos += 1;
            // gr.offset() is the glyph run's absolute x within the line
            // (parley accumulates advances of preceding runs AND of preceding
            // same-style splits of this run), so sub-runs start at 0 relative
            let run_x = gr.offset();
            // split the glyph run further at inline-span boundaries that
            // parley doesn't know about (strike, underline); sub-run widths
            // come from cluster advances, assigned by cluster start so no
            // advance is lost at a boundary (no drift)
            // inline spans in DISPLAY coordinates: concealed span prefixes
            // (e.g. a footnote's "[^") map forward to the first visible char,
            // so source-space intersection tests would wrongly merge the span
            // into the preceding run — test in display space instead
            let span_disps: Vec<(usize, usize, &crate::model::InlineSpan)> = block
                .inlines
                .iter()
                .map(|sp| (bl.to_disp(sp.range.start, bstart), bl.to_disp(sp.range.end, bstart), sp))
                .collect();
            let mut bounds: Vec<usize> = vec![s0, e0];
            for (ds, de, _) in &span_disps {
                if *ds > s0 && *ds < e0 {
                    bounds.push(*ds);
                }
                if *de > s0 && *de < e0 {
                    bounds.push(*de);
                }
            }
            bounds.sort_unstable();
            bounds.dedup();
            let mut sub_x = 0.0f32;
            for w in bounds.windows(2) {
                let (s, e) = (w[0], w[1]);
                if e <= s {
                    continue;
                }
                let text = bl.display_text[s..e].to_string();
                let w: f32 = clusters
                    .iter()
                    .filter(|(cr, _)| cr.start >= s && cr.start < e)
                    .map(|(_, a)| a)
                    .sum();
                // style = merge of spans intersecting the sub-run's display range
                let mut style = Style::default();
                for (ds, de, sp) in &span_disps {
                    if *ds < e && *de > s {
                        style.bold |= sp.style.bold;
                        style.italic |= sp.style.italic;
                        style.strike |= sp.style.strike;
                        style.code |= sp.style.code;
                        if sp.style.link.is_some() {
                            style.link = sp.style.link.clone();
                        }
                        if sp.style.image.is_some() {
                            style.image = sp.style.image.clone();
                        }
                        if sp.style.footnote.is_some() {
                            style.footnote = sp.style.footnote.clone();
                        }
                        style.math |= sp.style.math;
                        style.underline |= sp.style.underline;
                        if sp.style.color.is_some() {
                            style.color = sp.style.color;
                        }
                    }
                }
                // heading base style
                if let BlockKind::Heading { .. } = block.kind {
                    style.bold = true;
                }
                if matches!(block.kind, BlockKind::CodeBlock { .. }) {
                    style.code = true;
                }
                out.push(RunGeom {
                    text,
                    x: run_x + sub_x,
                    y,
                    w,
                    h,
                    disp_range: s..e,
                    style: style.clone(),
                    mono: bl.font.family == "monospace" || style.code,
                });
                sub_x += w;
            }
        }
    }
    out
}

/// Selection rectangles (block-local) for a global selection range.
pub fn selection_rects(bl: &BlockLayout, block: &Block, anchor: usize, head: usize) -> Vec<(f32, f32, f32, f32)> {
    let bstart = block.range.start;
    let s = bl.to_disp(anchor.min(head), bstart);
    let e = bl.to_disp(anchor.max(head), bstart);
    let sel = parley::Selection::new(
        Cursor::from_byte_index(&bl.layout, s, parley::Affinity::Downstream),
        Cursor::from_byte_index(&bl.layout, e, parley::Affinity::Upstream),
    );
    sel.geometry(&bl.layout)
        .into_iter()
        .map(|(bb, _)| (bb.x0 as f32, bb.y0 as f32, (bb.x1 - bb.x0) as f32, (bb.y1 - bb.y0) as f32))
        .collect()
}

/// Per-block vertical spacing (top, bottom) in px, by kind.
pub fn block_spacing(block: &Block, font: &FontSpec) -> (f32, f32) {
    let u = font.line_height;
    match &block.kind {
        BlockKind::Blank => (u * 0.1, u * 0.1),
        BlockKind::Heading { level } => {
            let extra = if *level <= 2 { u * 0.6 } else { u * 0.3 };
            (extra, u * 0.25)
        }
        BlockKind::CodeBlock { .. } => (u * 0.3, u * 0.3),
        BlockKind::Table { .. } => (u * 0.3, u * 0.3),
        BlockKind::Rule { .. } => (u * 0.4, u * 0.4),
        BlockKind::Html => (0.0, 0.0),
        // a loose-list item (blank lines in the list) renders its content as
        // paragraphs: give it paragraph-like spacing below
        BlockKind::ListItem { loose: true, .. } => (u * 0.15, u * 0.55),
        _ => (u * 0.15, u * 0.15),
    }
}

/// Heading font size multiplier by level.
pub fn heading_size(level: u8, base: f32) -> f32 {
    match level {
        1 => base * 1.9,
        2 => base * 1.55,
        3 => base * 1.3,
        4 => base * 1.15,
        5 => base * 1.05,
        _ => base,
    }
}

fn build_block_layout(
    lcx: &mut LayoutContext<Brush>,
    fcx: &mut FontContext,
    src: &str,
    block: &Block,
    block_index: usize,
    width: f32,
    font: &FontSpec,
    _caret: Option<usize>,
    link_urls: &std::collections::HashMap<usize, String>,
) -> BlockLayout {
    // Display region: block content without trailing newline(s).
    let bstart = block.range.start;
    let mut bend = block.range.end;
    while bend > bstart && matches!(src.as_bytes().get(bend - 1), Some(b'\n') | Some(b'\r')) {
        bend -= 1;
    }
    let content_len = bend - bstart;

    let conceal = all_conceal_ranges(block, src);
    let mut hidden = vec![false; content_len];
    for r in &conceal {
        let s = r.start.max(bstart).min(bend);
        let e = r.end.max(bstart).min(bend);
        for i in s..e {
            hidden[i - bstart] = true;
        }
    }
    // Raw HTML spans are always hidden (sanitize: dropped).
    for m in &block.markers {
        if m.kind == MarkerKind::Code && is_html(src, &m.range) {
            for i in m.range.start..m.range.end.min(bend) {
                if i >= bstart {
                    hidden[i - bstart] = true;
                }
            }
        }
    }

    // Inline image constructs that render as real images: the whole
    // `![alt](url)` construct is replaced by an inline box in the display.
    let mut img_constructs: Vec<(std::ops::Range<usize>, String, f32, f32)> = Vec::new();
    let mut seen: Vec<usize> = Vec::new();
    // Table blocks paint their cells from per-cell layouts (which emit the
    // image boxes at the right grid position); block-level boxes would be
    // painted a second time at wrong coordinates, so skip them here.
    let is_table = matches!(block.kind, BlockKind::Table { .. });
    // Images whose URL cannot be loaded (offline bench: no remote fetches,
    // missing file) render as their alt text instead of a box.
    let mut alt_reveal: Vec<std::ops::Range<usize>> = Vec::new(); // md alt ranges to un-hide
    let mut alt_inject: Vec<(std::ops::Range<usize>, String)> = Vec::new(); // <img> tag -> alt text
    // inline spans carry style.image only when the alt text is non-empty
    // (pulldown emits no Text event for `![]()`), so also scan the image
    // markers themselves — they always exist and hold the construct range
    let mut image_constructs: Vec<std::ops::Range<usize>> = Vec::new();
    for sp in &block.inlines {
        if let Some(construct) = &sp.style.image {
            image_constructs.push(construct.clone());
        }
    }
    for m in &block.markers {
        if m.kind == crate::model::MarkerKind::Image {
            image_constructs.push(m.construct.clone());
        }
    }
    for construct in image_constructs {
        if seen.contains(&construct.start) {
            continue;
        }
        seen.push(construct.start);
        if is_table {
            continue;
        }
        // resolved URL from pulldown (handles reference-style images),
        // falling back to parsing the inline `![alt](url)` form
        let url = link_urls
            .get(&construct.start)
            .cloned()
            .or_else(|| crate::model::construct_parts(src, &construct).map(|(_, u)| u));
        if let Some(url) = url {
            if crate::image::url_loadable(&url) {
                // pandoc-style explicit size: `![alt](url =WxH)`
                let explicit = {
                    let b = src.as_bytes();
                    let mut j = construct.start;
                    if b.get(j) == Some(&b'!') {
                        j += 1;
                    }
                    let mut p = None;
                    while j + 1 < construct.end {
                        if b[j] == b']' && b[j + 1] == b'(' {
                            p = Some(j + 2);
                            break;
                        }
                        j += 1;
                    }
                    p.map(|ps| {
                        let mut pe = construct.end;
                        if b.get(pe.wrapping_sub(1)) == Some(&b')') {
                            pe -= 1;
                        }
                        &src[ps..pe.max(ps)]
                    })
                    .and_then(|r| crate::image::split_size_suffix(r).1)
                };
                let max_h = font.size * 1.35 * 40.0;
                let (w, h) = crate::image::image_box_size_sized(&url, explicit, width.max(10.0), max_h);
                img_constructs.push((construct.clone(), url, w, h));
            } else {
                // unloadable URL: reveal the alt text, conceal the rest
                if let Some(alt) = crate::model::image_alt_range(src, &construct) {
                    alt_reveal.push(alt);
                }
            }
        } else if let Some(alt) = crate::model::image_alt_range(src, &construct) {
            // unresolved reference-style image: still show the alt text
            alt_reveal.push(alt);
        }
    }
    // raw `<img src=...>` HTML tags render as inline image boxes too
    // (web editors render them; the tag itself stays concealed)
    for m in &block.markers {
        if is_table {
            break;
        }
        if m.kind == crate::model::MarkerKind::Html {
            if let Some((u, w, h)) = crate::image::parse_img_tag(&src[m.range.clone()]) {
                let (u, suffix) = crate::image::split_size_suffix(&u);
                if crate::image::url_loadable(u) {
                    let explicit = match (w, h) {
                        (Some(w), Some(h)) => Some((w, h)),
                        (Some(w), None) => Some((w, 0.0)),
                        (None, Some(h)) => Some((0.0, h)),
                        _ => suffix,
                    };
                    let max_h = font.size * 1.35 * 40.0;
                    let (bw, bh) = crate::image::image_box_size_sized(u, explicit, width.max(10.0), max_h);
                    img_constructs.push((m.range.clone(), u.to_string(), bw, bh));
                } else {
                    // unloadable: inject the alt text as visible glyphs
                    let alt = crate::image::img_tag_alt(&src[m.range.clone()])
                        .filter(|a| !a.is_empty())
                        .unwrap_or_else(|| u.to_string());
                    alt_inject.push((m.range.clone(), alt));
                }
            }
        }
    }
    img_constructs.sort_by_key(|c| c.0.start);
    // un-hide the alt bytes of unloadable markdown images so they render
    // as plain (image-styled) text while `![` / `](url)` stay concealed
    for r in &alt_reveal {
        for i in r.start.max(bstart)..r.end.min(bstart + content_len) {
            hidden[i - bstart] = false;
        }
    }

    // Build display text + maps.
    let mut display_text = String::with_capacity(content_len);
    let mut disp_to_src: Vec<usize> = Vec::with_capacity(content_len + 1);
    let mut src_to_disp: Vec<usize> = vec![0; content_len + 1];
    let mut pending_boxes: Vec<(usize, String, f32, f32)> = Vec::new(); // (disp, url, w, h)
    // source offset just past the last VISIBLE (emitted) char — the final
    // display position maps here, so past a concealed trailing range (e.g. a
    // code fence's closing ```) the caret stays at the content end, not the
    // block end
    let mut last_visible_end = bstart;
    let bytes = src.as_bytes();
    // A newline inside a block is a SOFT break in Markdown: it renders as a
    // plain continuation (a space, then natural word wrap), not a line break.
    // Only HARD breaks (two+ trailing spaces or a backslash before the
    // newline) render as an actual line break. Concealed newlines (table
    // delimiter etc.) stay hidden. Code blocks and tables are exempt: their
    // line structure is significant and must render line by line.
    let soften = !matches!(block.kind, BlockKind::CodeBlock { .. } | BlockKind::Table { .. });
    // A newline is a soft break only when the NEXT line is a lazy continuation
    // (no prefix marker of its own): if the next line starts a new list item,
    // quote, heading or fence, the line structure is significant and the
    // newline stays a visual line break.
    let next_line_has_marker = |nl_end: usize| -> bool {
        if nl_end >= bend {
            return false;
        }
        let mut e = nl_end;
        let b = src.as_bytes();
        while e < bend && !crate::model::is_nl(b[e]) {
            e += 1;
        }
        let prefix = scan_line_prefix(src, nl_end, e);
        prefix.tokens.iter().any(|t| !matches!(t, PrefixToken::Indent(_)))
    };
    let is_hard_break = |i: usize| -> bool {
        let mut j = i;
        let mut spaces = 0;
        while j > bstart {
            let b = bytes[j - 1];
            if b == b' ' || b == b'\t' {
                spaces += 1;
                j -= 1;
            } else {
                break;
            }
        }
        if j > bstart && bytes[j - 1] == b'\\' {
            return true; // backslash-escaped newline
        }
        spaces >= 2
    };
    // inline <br> tags: concealed as markup, but emit a real line break
    let br_marks: Vec<std::ops::Range<usize>> = if matches!(block.kind, BlockKind::CodeBlock { .. }) {
        Vec::new()
    } else {
        block
            .markers
            .iter()
            .filter(|m| m.kind == MarkerKind::Html)
            .map(|m| m.range.clone())
            .filter(|r| {
                let t = src[r.clone()].trim().to_ascii_lowercase();
                t.starts_with("<br")
            })
            .collect()
    };
    let mut i = bstart;
    while i < bend {
        // an unloadable `<img>` tag injects its alt text as visible glyphs
        // (the tag itself stays concealed)
        if let Some((r, alt)) = alt_inject.iter().find(|(r, _)| i >= r.start && i < r.end) {
            let r = r.clone();
            let alt = alt.clone();
            if i == r.start {
                let disp = display_text.len();
                for ch in alt.chars() {
                    disp_to_src.push(r.start - bstart);
                    display_text.push(ch);
                }
                for k in r.start..r.end.min(bend) {
                    if k - bstart <= content_len {
                        src_to_disp[k - bstart] = disp;
                    }
                }
                last_visible_end = r.end.min(bend);
            }
            i = r.end.min(bend);
            continue;
        }
        // an image construct is replaced wholesale by an inline box
        if let Some((cr, url, w, h)) = img_constructs.iter().find(|(cr, _, _, _)| i >= cr.start && i < cr.end) {
            let cr = cr.clone();
            let url = url.clone();
            let disp = display_text.len();
            if i == cr.start {
                // no disp_to_src push: the box emits no display char, and the
                // next real char keeps index `disp`
                pending_boxes.push((disp, url, *w, *h));
            }
            for k in cr.start..cr.end.min(bend) {
                if k - bstart <= content_len {
                    src_to_disp[k - bstart] = disp;
                }
            }
            i = cr.end.min(bend);
            continue;
        }
        // advance over UTF-8 char
        let ch_len = utf8_len(bytes[i]);
        if i - bstart < content_len && !hidden[i - bstart] {
            let ch = &src[i..i + ch_len];
            if ch == "\n" || ch == "\r" {
                // newline unit: \r\n counts as one
                let mut nl_len = ch_len;
                if ch == "\r" && i + 1 < bend && bytes[i + 1] == b'\n' {
                    nl_len += 1;
                }
                // a newline directly after another newline is a paragraph
                // break — always a real line break, even inside lists/quotes
                // (soft breaks elsewhere render as a single space)
                let prev_is_nl = i > bstart && matches!(bytes[i - 1], b'\n' | b'\r');
                if !soften || is_hard_break(i) || next_line_has_marker(i + nl_len) || prev_is_nl {
                    // keep the line break in the display text
                    for k in 0..nl_len {
                        src_to_disp[i + k - bstart] = display_text.len();
                        disp_to_src.push(i + k - bstart);
                        display_text.push(bytes[i + k] as char);
                    }
                    last_visible_end = i + nl_len;
                } else {
                    // soft break: renders as a space (continuation)
                    src_to_disp[i - bstart] = display_text.len();
                    disp_to_src.push(i - bstart);
                    display_text.push(' ');
                    last_visible_end = i + nl_len;
                    if nl_len > 1 {
                        src_to_disp[i + 1 - bstart] = display_text.len();
                    }
                }
                i += nl_len;
                continue;
            }
            // HTML entity (`&amp;`, `&#169;`, `&#xA9;`): decode into a single
            // display char; all entity bytes map to that display position.
            // Code blocks AND code spans are exempt — entities are literal there.
            let in_code_span = block
                .markers
                .iter()
                .any(|m| m.kind == MarkerKind::Code && m.construct.start < i && i < m.construct.end);
            if bytes[i] == b'&' && !in_code_span && !matches!(block.kind, BlockKind::CodeBlock { .. }) {
                if let Some((decoded, elen)) = crate::model::decode_entity(src, i, bend) {
                    // disp_to_src is indexed by DISPLAY BYTE: push one entry per
                    // emitted byte (the decoded char may itself be multibyte)
                    for k in 0..elen {
                        if i + k - bstart <= content_len {
                            src_to_disp[i + k - bstart] = display_text.len();
                        }
                    }
                    for _ in 0..decoded.len() {
                        disp_to_src.push(i - bstart);
                    }
                    display_text.push_str(&decoded);
                    last_visible_end = i + elen;
                    i += elen;
                    continue;
                }
            }
            src_to_disp[i - bstart] = display_text.len();
            // one disp_to_src entry per display BYTE (parley cursor indices are
            // byte indices); all bytes of a multibyte char map to its start
            for k in 0..ch_len {
                if i + k - bstart <= content_len {
                    src_to_disp[i + k - bstart] = display_text.len();
                }
                disp_to_src.push(i - bstart);
            }
            display_text.push_str(ch);
            last_visible_end = i + ch_len;
        } else if let Some(br) = br_marks.iter().find(|br| br.start == i) {
            // hidden inline <br>: emit a real line break in the display text
            let end = br.end.min(bend);
            for k in i..end {
                if k - bstart <= content_len {
                    src_to_disp[k - bstart] = display_text.len();
                }
            }
            disp_to_src.push(i - bstart);
            display_text.push('\n');
            last_visible_end = end;
            i = end;
            continue;
        } else {
            // hidden: map to the current display position (before next visible char)
            src_to_disp[i - bstart] = display_text.len();
        }
        i += ch_len;
    }
    src_to_disp[content_len] = display_text.len();
    disp_to_src.push(last_visible_end.max(bstart) - bstart);

    // Base style by block kind.
    let (base_size, mono, bold) = match &block.kind {
        BlockKind::Heading { level } => (heading_size(*level, font.size), false, *level <= 2),
        BlockKind::CodeBlock { .. } => (font.size * 0.92, true, false),
        BlockKind::Html => (font.size, false, false),
        _ => (font.size, false, false),
    };
    let base_family = if mono { "monospace" } else { font.family.as_str() };

    // Build the parley layout.
    let mut layout: Layout<Brush> = Layout::new();
    // quantize=false, like i-slint-core's sharedparley shaping, so advances
    // match the glyphs Slint paints bit-for-bit
    let mut builder = lcx.ranged_builder(fcx, &display_text, 1.0, false);
    // default style
    builder.push_default(StyleProperty::FontFamily(parley_family(base_family)));
    builder.push_default(StyleProperty::FontSize(base_size));
    builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(1.35)));
    builder.push_default(StyleProperty::Brush([20, 20, 20, 255]));
    // break overlong words (long URLs etc.) instead of overflowing the page
    builder.push_default(StyleProperty::OverflowWrap(parley::OverflowWrap::BreakWord));
    if bold {
        builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
    }
    // inline spans → display ranges
    for span in &block.inlines {
        let ds = src_to_disp[span.range.start.saturating_sub(bstart).min(content_len)];
        let de = src_to_disp[span.range.end.saturating_sub(bstart).min(content_len)];
        if ds >= de {
            continue;
        }
        let st = &span.style;
        if st.bold {
            builder.push(StyleProperty::FontWeight(FontWeight::BOLD), ds..de);
        }
        if st.italic {
            builder.push(StyleProperty::FontStyle(FontStyle::Italic), ds..de);
        }
        if st.code {
            builder.push(StyleProperty::FontFamily(parley_family("monospace")), ds..de);
            builder.push(StyleProperty::FontSize(base_size * 0.92), ds..de);
        }
        if st.math {
            builder.push(StyleProperty::FontFamily(parley_family("monospace")), ds..de);
            builder.push(StyleProperty::FontStyle(FontStyle::Italic), ds..de);
        }
        // color cues for links/images/footnotes (metrics unaffected)
        if st.link.is_some() {
            builder.push(StyleProperty::Brush([10, 80, 200, 255]), ds..de);
        }
        if st.image.is_some() {
            builder.push(StyleProperty::Brush([120, 60, 160, 255]), ds..de);
        }
        if st.footnote.is_some() {
            // footnote refs/labels render as a raised superscript in link color
            builder.push(StyleProperty::FontSize(base_size * 0.62), ds..de);
            builder.push(StyleProperty::VerticalAlign(parley::style::VerticalAlign::SUPER), ds..de);
            builder.push(StyleProperty::Brush([10, 80, 200, 255]), ds..de);
        }
        if st.strike {
            // strikethrough doesn't affect metrics; nothing to push for layout
        }
    }
    // image inline boxes (in-flow, so text wraps around them)
    for (k, (disp, _url, w, h)) in pending_boxes.iter().enumerate() {
        builder.push_inline_box(parley::InlineBox {
            id: k as u64,
            kind: parley::InlineBoxKind::InFlow,
            index: *disp,
            width: *w,
            height: *h,
            baseline: None,
            vertical_align: parley::style::VerticalAlign::BASELINE,
        });
    }
    builder.build_into(&mut layout, &display_text);
    layout.break_all_lines(Some(width.max(10.0)));

    let height = layout.height();
    // Tables: row heights are measured by LayoutEngine::table_row_geometry
    // (cached cell layouts) and patched into the block in layout_block.
    let table_row_y: Vec<f32> = Vec::new();

    // resolve box positions from the laid-out lines
    let mut image_boxes: Vec<ImageBox> = Vec::with_capacity(pending_boxes.len());
    for (k, (disp, url, w, h)) in pending_boxes.iter().enumerate() {
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        'outer: for line in layout.lines() {
            for item in line.items() {
                if let parley::PositionedLayoutItem::InlineBox(b) = item {
                    if b.id == k as u64 {
                        x = b.x;
                        y = b.y;
                        break 'outer;
                    }
                }
            }
        }
        image_boxes.push(ImageBox { disp: *disp, x, y, w: *w, h: *h, url: url.clone() });
    }

    let conceal: Vec<ByteRange> = conceal.iter().map(|r| (r.start.saturating_sub(bstart))..(r.end.saturating_sub(bstart))).collect();
    BlockLayout {
        block_index,
        block_start: bstart,
        display_text,
        disp_to_src,
        src_to_disp,
        conceal,
        layout,
        font: FontSpec { family: base_family.to_string(), size: base_size, line_height: font.line_height },
        height,
        width,
        image_boxes,
        table_row_y,
    }
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

fn is_html(src: &str, r: &Range<usize>) -> bool {
    src.get(r.clone()).map(|s| s.trim_start().starts_with('<')).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Visual caret movement (up/down across blocks) and line home/end
// ---------------------------------------------------------------------------

/// Move the caret one visual line up/down, preserving the x coordinate.
/// `layouts` are the per-block layouts in document order.
pub fn move_vertical(
    layouts: &[&BlockLayout],
    blocks: &[Block],
    src: &str,
    sel: &mut Selection,
    dir_up: bool,
    select: bool,
) {
    let off = sel.head;
    // find current block (half-open: boundary offsets belong to the next block)
    let bi = blocks.iter().position(|b| b.contains_caret(off)).unwrap_or(blocks.len() - 1);
    let bl = layouts[bi];
    let bstart = blocks[bi].range.start;
    let disp = bl.to_disp(off, bstart);
    let cur = Cursor::from_byte_index(&bl.layout, disp, parley::Affinity::Downstream);
    let bb = cur.geometry(&bl.layout, bl.width);
    // bb.x0 is the caret's x; bb.x1 is NOT the caret's right edge (parley
    // returns an extended box), so the midpoint would skew the target column
    let x = bb.x0 as f32;
    let line_idx = bl.line_index_of_disp(disp);

    let nlines = bl.line_count();
    let target: Option<(usize, usize)> = if dir_up {
        if line_idx > 0 {
            Some((bi, line_idx - 1))
        } else if bi > 0 {
            let prev = layouts[bi - 1];
            Some((bi - 1, prev.line_count().saturating_sub(1)))
        } else {
            None
        }
    } else if line_idx + 1 < nlines {
        Some((bi, line_idx + 1))
    } else if bi + 1 < layouts.len() {
        Some((bi + 1, 0))
    } else {
        None
    };

    let Some((tbi, tline)) = target else {
        // at document edge: go to start/end of doc (snapped to the first
        // visible byte at the top, so e.g. a leading "# " is skipped)
        if dir_up {
            let bl0 = layouts[0];
            let mut rel = 0;
            for r in &bl0.conceal {
                if r.start <= rel && rel < r.end {
                    rel = r.end;
                }
            }
            sel.collapse(blocks[0].range.start + rel);
        } else {
            sel.collapse(src.len());
        }
        if select {
            // keep anchor
        } else {
            sel.anchor = sel.head;
        }
        return;
    };

    let tl = layouts[tbi];
    let new_off = if tl.line_count() == 0 || tl.layout.len() == 0 {
        // empty block (e.g. blank line): caret goes to its start
        blocks[tbi].range.start
    } else {
        let Some(tm) = tl.layout.get(tline).map(|l| l.metrics().clone()) else { return };
        // tables paint rows at variable heights (table_row_y), not at the
        // display layout's even line spacing — aim at the painted row
        let y_local = if !tl.table_row_y.is_empty() {
            tl.table_row_y.get(tline).copied().unwrap_or(0.0) + tl.font.line_height / 2.0
        } else {
            (tm.block_min_coord + tm.block_max_coord) / 2.0
        };
        let hit = Cursor::from_point(&tl.layout, x, y_local);
        // never land inside a concealed run (table pipes, fence backticks,
        // list markers): snap to the visible edge past it
        let off = tl.to_src(hit.index(), blocks[tbi].range.start);
        let rel = off.saturating_sub(blocks[tbi].range.start);
        blocks[tbi].range.start + tl.snap_src_visible(rel, true)
    };
    sel.head = new_off;
    if !select {
        sel.anchor = new_off;
    }
}

/// Triple-click semantics: select the whole VISUAL line containing `off`
/// (for a soft-wrapped paragraph that is the clicked wrapped row, not the
/// whole source line), snapped to visible edges so concealed line prefixes
/// are excluded.
pub fn select_visual_line(layouts: &[&BlockLayout], blocks: &[Block], src: &str, off: usize, sel: &mut Selection) {
    let _ = src;
    let bi = blocks.iter().position(|b| b.contains_caret(off)).unwrap_or(blocks.len() - 1);
    let bl = layouts[bi];
    let bstart = blocks[bi].range.start;
    let disp = bl.to_disp(off, bstart);
    let li = bl.line_index_of_disp(disp);
    let Some(line) = bl.layout.get(li) else { return };
    let tr = line.text_range();
    let s = bl.to_src(tr.start, bstart);
    let e = bl.to_src(tr.end, bstart);
    let s = bstart + bl.snap_src_visible(s.saturating_sub(bstart), true);
    let e = bstart + bl.snap_src_visible(e.saturating_sub(bstart), false);
    *sel = Selection::range(s.min(e), e.max(s));
}

/// Move to the start of the visual line containing the caret.
pub fn move_visual_line_start(layouts: &[&BlockLayout], blocks: &[Block], src: &str, sel: &mut Selection, select: bool) {
    let off = sel.head;
    let bi = blocks.iter().position(|b| b.contains_caret(off)).unwrap_or(blocks.len() - 1);
    let bl = layouts[bi];
    let disp = bl.to_disp(off, blocks[bi].range.start);
    let line_idx = bl.line_index_of_disp(disp);
    let Some(line) = bl.layout.get(line_idx) else { return };
    let start_disp = line.text_range().start;
    // skip a concealed line prefix (heading #s, list marker, quote >,
    // footnote `[^label]: `, table leading pipe): Home lands on the first
    // visible byte of the visual line
    let off0 = bl.to_src(start_disp, blocks[bi].range.start);
    let rel0 = off0.saturating_sub(blocks[bi].range.start);
    let mut new_off = blocks[bi].range.start + bl.snap_src_visible(rel0, true);
    // footnote definition: Home lands past the whole `[^label]: ` prefix
    // (the label renders but is not typeable)
    if line_idx == 0 {
        let line = blocks[bi].lines.first().cloned().unwrap_or(blocks[bi].range.clone());
        if let Some(cs) = crate::model::footnote_def_content_start(src, &blocks[bi], &line) {
            new_off = new_off.max(cs);
        }
    }
    sel.head = new_off;
    if !select {
        sel.anchor = new_off;
    }
}

/// Move to the end of the visual line containing the caret.
pub fn move_visual_line_end(layouts: &[&BlockLayout], blocks: &[Block], sel: &mut Selection, select: bool) {
    let off = sel.head;
    let bi = blocks.iter().position(|b| b.contains_caret(off)).unwrap_or(blocks.len() - 1);
    let bl = layouts[bi];
    let disp = bl.to_disp(off, blocks[bi].range.start);
    let line_idx = bl.line_index_of_disp(disp);
    let Some(line) = bl.layout.get(line_idx) else { return };
    // parley line ranges include the trailing '\n'; End should stop before it
    let tr = line.text_range();
    let mut end_disp = tr.end;
    if end_disp > tr.start && bl.display_text.as_bytes().get(end_disp - 1) == Some(&b'\n') {
        end_disp -= 1;
    }
    // a concealed run at the line end (table trailing pipe, fence backticks)
    // is skipped: End lands on the last visible byte
    let off1 = bl.to_src(end_disp, blocks[bi].range.start);
    let rel1 = off1.saturating_sub(blocks[bi].range.start);
    let new_off = blocks[bi].range.start + bl.snap_src_visible(rel1, false);
    sel.head = new_off;
    if !select {
        sel.anchor = new_off;
    }
}

/// Re-parse helper for tests.
pub fn parsed(src: &str) -> ParsedDoc {
    parse(src)
}
