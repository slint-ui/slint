//! Editing ops: pure functions `(doc, selection, ctx) -> ()` mutating the
//! source-first document (docs/plan.md §2/§3). Every op goes through
//! [`Doc`], so inverse edits are recorded for undo automatically.
//!
//! Ops that need structure re-parse via [`OpCtx`] (which the caller refreshes
//! after each mutation).

use crate::doc::{Doc, Selection};
use crate::model::*;
use crate::model::ParsedDoc;
use crate::parse::{parse, split_lines};
use crate::table::{self, TableGrid};

/// Op context: a snapshot of the source + parse used to make decisions.
/// Callers refresh it after mutations: `ctx.refresh(&doc)`.
#[derive(Clone)]
pub struct OpCtx {
    pub src: String,
    pub parsed: ParsedDoc,
    /// `Doc::version` the current `parsed` was built from; `refresh` skips the
    /// reparse when the document has not mutated since.
    refreshed_at: u64,
}

impl OpCtx {
    pub fn new(src: &str) -> Self {
        Self { src: src.to_string(), parsed: parse(src), refreshed_at: 0 }
    }
    pub fn refresh(&mut self, doc: &Doc) {
        // Skip the full reparse when the document has not changed since the
        // last refresh (ops often refresh several times per transaction; only
        // the first one after an actual mutation pays for the parse).
        if doc.version == self.refreshed_at {
            return;
        }
        self.src = doc.text.text();
        self.parsed = parse(&self.src);
        self.refreshed_at = doc.version;
    }
    pub fn block_at(&self, off: usize) -> (usize, &Block) {
        let i = self.parsed.block_index_for_offset(off);
        (i, &self.parsed.blocks[i])
    }
}

fn line_end_no_nl(src: &str, line: &ByteRange) -> usize {
    let b = src.as_bytes();
    let mut e = line.end.min(src.len());
    if e > line.start && (b[e - 1] == b'\n' || b[e - 1] == b'\r') {
        // strip the whole newline unit (`\r\n` is two bytes)
        if b[e - 1] == b'\n' && e - 1 > line.start && b[e - 2] == b'\r' {
            e -= 2;
        } else {
            e -= 1;
        }
    }
    e.max(line.start)
}

// ---------------------------------------------------------------------------
// Low-level helpers
// ---------------------------------------------------------------------------

pub fn delete_selection(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx) -> Vec<ByteRange> {
    if sel.is_empty() {
        return Vec::new();
    }
    let r = sel.ordered_range();
    let (_, block) = ctx.block_at(r.start);
    // If the deletion intersects an inline construct but does not cover it
    // wholly, delete ALL of that construct's marker ranges too — otherwise a
    // half-deleted `**…**` would leave an orphan delimiter that renders as
    // visible raw text. (Fully covered constructs lose their markers with
    // the range itself.)
    let mut dels: Vec<ByteRange> = vec![r.clone()];
    for m in &block.markers {
        if !is_inline_marker(m.kind) {
            continue;
        }
        let c = &m.construct;
        let intersects = c.start < r.end && c.end > r.start;
        let fully_covered = c.start >= r.start && c.end <= r.end;
        if intersects && !fully_covered {
            for mm in &block.markers {
                if mm.construct == *c {
                    dels.push(mm.range.clone());
                }
            }
        }
    }
    dels.sort_by_key(|d| d.start);
    dels.dedup();
    // merge overlapping ranges
    let mut merged: Vec<ByteRange> = Vec::new();
    for d in dels {
        if let Some(last) = merged.last_mut() {
            if d.start <= last.end {
                last.end = last.end.max(d.end);
                continue;
            }
        }
        merged.push(d);
    }
    let edits: Vec<(usize, usize, usize)> =
        merged.iter().map(|d| (d.start, d.end - d.start, 0)).collect();
    for d in merged.iter().rev() {
        doc.delete(d.clone());
    }
    sel.collapse(map_point(r.start, &edits));
    merged
}

/// Replace the selection with `text` (plain, no newline semantics).
pub fn replace_selection(doc: &mut Doc, sel: &mut Selection, text: &str, ctx: &OpCtx) {
    let start = sel.start();
    delete_selection(doc, sel, ctx);
    // the deletion may have shrunk the doc below `start` — clamp before use
    let start = doc.text.clamp_boundary(start);
    doc.insert(start, text);
    sel.collapse(start + text.len());
}

// ---------------------------------------------------------------------------
// Movement (horizontal, source-line based; visual moves live in layout.rs)
// ---------------------------------------------------------------------------

// -- concealed-character skipping -------------------------------------------
// The view conceals markers (#, -, **, pipes, ...); caret movement and
// deletion must skip those invisible runs instead of landing on / deleting
// them one raw character at a time.

fn byte_hidden(ranges: &[ByteRange], i: usize) -> bool {
    ranges.iter().any(|r| r.start <= i && i < r.end)
}

fn conceal_at(ctx: &OpCtx, off: usize) -> Vec<ByteRange> {
    let (_, block) = ctx.block_at(off);
    all_conceal_ranges(block, &ctx.src)
}

/// End of a line's "forbidden prefix zone" [line.start, zone_end): the caret
/// must never rest inside it, because typing there would corrupt the block
/// structure — a line prefix with real markers (heading `# `, list `- `,
/// quote `> `, nested indent+marker) or a footnote-def label `[^x]: `.
fn line_prefix_zone_end(ctx: &OpCtx, block: &Block, line: &ByteRange) -> Option<usize> {
    if matches!(block.kind, BlockKind::CodeBlock { .. }) {
        return None; // fence lines are handled by the fully-concealed check
    }
    let le = line_end_no_nl(&ctx.src, line);
    let prefix = scan_line_prefix(&ctx.src, line.start, le);
    let has_marker = prefix.tokens.iter().any(|t| !matches!(t, PrefixToken::Indent(_)));
    let mut end = if has_marker { Some(prefix.range.end) } else { None };
    if let Some(cs) = footnote_def_content_start(&ctx.src, block, line) {
        end = Some(end.map_or(cs, |e| e.max(cs)));
    }
    end
}

/// Cell content ranges of a table row line (row 0 = header included).
fn table_line_cells(ctx: &OpCtx, block: &Block, line: &ByteRange) -> Vec<ByteRange> {
    if !matches!(block.kind, BlockKind::Table { .. }) {
        return Vec::new();
    }
    let Some(grid) = table::parse_table(&ctx.src, block) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in &grid.rows {
        for cell in row {
            if cell.content.start >= line.start && cell.content.end <= line.end {
                out.push(cell.content.clone());
            }
        }
    }
    out
}

/// The trailing hard-break zone of a line (two+ spaces/tabs or a backslash
/// right before the newline) in a non-code, non-table block. Those bytes are
/// invisible in the render (they ARE the line break) and must never hold the
/// caret or receive typed text — typing between the two spaces would silently
/// downgrade the hard break to a soft one.
fn hard_break_zone(ctx: &OpCtx, block: &Block, line: &ByteRange) -> Option<ByteRange> {
    if !matches!(
        block.kind,
        BlockKind::Paragraph | BlockKind::Heading { .. } | BlockKind::ListItem { .. } | BlockKind::Html | BlockKind::FootnoteDef { .. }
    ) {
        return None;
    }
    let le = line_end_no_nl(&ctx.src, line);
    let b = ctx.src.as_bytes();
    if le <= line.start || le > ctx.src.len() {
        return None;
    }
    // the newline itself must be present (a hard break needs a line break)
    if !matches!(b.get(le), Some(b'\n') | Some(b'\r')) {
        return None;
    }
    let mut s = le;
    while s > line.start && matches!(b.get(s - 1), Some(b' ') | Some(b'\t')) {
        s -= 1;
    }
    if le - s >= 2 {
        return Some(s..le);
    }
    if s > line.start && b.get(s - 1) == Some(&b'\\') {
        return Some(s - 1..le);
    }
    None
}

/// True when every byte of the line's content is concealed (fence lines, the
/// table delimiter row, a setext underline): the line has no caret position.
fn line_fully_concealed(ctx: &OpCtx, block: &Block, line: &ByteRange) -> bool {
    let le = line_end_no_nl(&ctx.src, line);
    if le <= line.start {
        return false;
    }
    // a line with a scannable prefix marker (quote `> `, list `- `, heading
    // `# `) still has a valid caret position at the marker's end (its
    // content start), even when the content is empty — only lines whose
    // whole content is concealed with NO marker (fences, table delimiter,
    // setext underline) have no caret position at all
    if line_prefix_zone_end(ctx, block, line).is_some() {
        return false;
    }
    let ranges = all_conceal_ranges(block, &ctx.src);
    let mut covered = line.start;
    for r in &ranges {
        if r.end <= line.start || r.start >= le {
            continue;
        }
        if r.start > covered {
            return false;
        }
        covered = covered.max(r.end);
        if covered >= le {
            return true;
        }
    }
    covered >= le
}

/// Structural conceal runs — the caret never rests on them, movement jumps
/// across: everything in rule/footnote-def/code blocks, table delimiter rows
/// and pipes, and a callout's `[!TAG]`. Inline runs (emphasis, links, images,
/// code spans inside paragraph-like blocks) may be rested on at their edges.
fn run_is_structural(ctx: &OpCtx, block: &Block, r: &ByteRange) -> bool {
    match block.kind {
        BlockKind::Rule { .. } | BlockKind::FootnoteDef { .. } | BlockKind::CodeBlock { .. } => true,
        BlockKind::Table { ref delimiter, .. } => {
            if r.start >= delimiter.start && r.end <= delimiter.end {
                return true;
            }
            r.end - r.start == 1 && ctx.src.as_bytes().get(r.start) == Some(&b'|')
        }
        _ => {
            // callout tag: the conceal range may be MERGED with the line's
            // quote prefix (`> [!NOTE]` conceals as one 35..46 run), so test
            // overlap, not containment
            if let Some((_, tag)) = detect_callout(&ctx.src, block) {
                if r.start < tag.end && tag.start < r.end {
                    return true;
                }
            }
            // hard-break trailing spaces/backslash: structural, crossed whole
            let li = block.line_index_at(r.start);
            if let Some(line) = block.lines.get(li) {
                if let Some(hz) = hard_break_zone(ctx, block, line) {
                    if r.start < hz.end && hz.start < r.end {
                        return true;
                    }
                }
            }
            false
        }
    }
}

/// The block immediately before `off` in SOURCE order. Footnote-def blocks
/// are moved to the end of the block vector, so vector-index neighbors are
/// not necessarily source neighbors.
fn prev_block_src<'a>(ctx: &'a OpCtx, off: usize) -> Option<&'a Block> {
    ctx.parsed
        .blocks
        .iter()
        .filter(|b| b.range.end <= off)
        .max_by_key(|b| b.range.end)
}

/// The block immediately after `off` in SOURCE order (see prev_block_src).
fn next_block_src<'a>(ctx: &'a OpCtx, off: usize) -> Option<&'a Block> {
    ctx.parsed
        .blocks
        .iter()
        .filter(|b| b.range.start >= off)
        .min_by_key(|b| b.range.start)
}

/// The visible position at the end of the line before `block.lines[li]`
/// (or before the block when li == 0).
fn prev_line_end(doc: &Doc, ctx: &OpCtx, _bi: usize, block: &Block, li: usize) -> usize {
    let len = ctx.src.len();
    if li > 0 {
        line_end_no_nl(&ctx.src, &block.lines[li - 1])
    } else if let Some(pb) = prev_block_src(ctx, block.range.start) {
        pb.lines
            .last()
            .map(|l| line_end_no_nl(&ctx.src, l))
            .unwrap_or(pb.range.end)
            .min(len)
    } else {
        // document start: clamp to the first VISIBLE position (the block may
        // sit at source offset 0 while being a footnote def rendered at the
        // end — "no previous block" must be judged in source order)
        next_visible(doc, ctx, 0).min(len)
    }
}

/// The start of the line after `block.lines[li]` (or of the next block).
fn next_line_start(ctx: &OpCtx, _bi: usize, block: &Block, li: usize) -> usize {
    let len = ctx.src.len();
    if let Some(l) = block.lines.get(li + 1) {
        return l.start.min(len);
    }
    if let Some(nb) = next_block_src(ctx, block.range.end) {
        if let Some(l) = nb.lines.first() {
            return l.start.min(len);
        }
        return nb.range.start.min(len);
    }
    len
}

/// Previous offset whose byte is visible: one grapheme left, skipping
/// concealed runs. Structural zones (line prefixes with markers, footnote
/// labels, table pipes/delimiter, fully concealed lines like fences) are
/// crossed wholesale — the previous visible position is the previous line's
/// end (or the previous table row's last cell). Inline runs (emphasis
/// markers) may be rested on at their left edge.
fn prev_visible(doc: &Doc, ctx: &OpCtx, off: usize) -> usize {
    let len = doc.text.len();
    let mut cur = doc.text.prev_grapheme_boundary(off);
    if cur >= off {
        // off == 0: snap to the first visible byte when the document starts
        // with a concealed prefix (e.g. "# ")
        let ranges = conceal_at(ctx, 0);
        if let Some(r) = ranges.iter().find(|r| r.start == 0) {
            return r.end.min(len);
        }
        return off;
    }
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 4096 || cur > len {
            return cur.min(len);
        }
        let (bi, block) = ctx.block_at(cur);
        let li = block.line_index_at(cur);
        let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
        // forbidden line prefix (marker line / footnote label)
        if let Some(zone_end) = line_prefix_zone_end(ctx, &block, &line) {
            if cur >= line.start && cur < zone_end {
                if bi == 0 && li == 0 {
                    // document start: inside the zone the caret falls back to
                    // the zone's left edge, past it to its right edge
                    return if off >= zone_end { zone_end.min(len) } else { line.start };
                }
                return prev_line_end(doc, ctx, bi, &block, li);
            }
        }
        // table rows: only cell contents are caret positions
        if matches!(block.kind, BlockKind::Table { .. }) {
            let cells = table_line_cells(ctx, &block, &line);
            if !cells.is_empty() && !cells.iter().any(|c| c.start <= cur && cur <= c.end) {
                if let Some(c) = cells.iter().rev().find(|c| c.end <= cur) {
                    return c.end.min(len);
                }
                for j in (0..li).rev() {
                    if let Some(c) = table_line_cells(ctx, &block, &block.lines[j]).last() {
                        return c.end.min(len);
                    }
                }
                return prev_line_end(doc, ctx, bi, &block, li);
            }
        }
        // fully concealed line (fence, delimiter, setext underline)
        if line_fully_concealed(ctx, &block, &line) {
            if bi == 0 && li == 0 {
                let le = line_end_no_nl(&ctx.src, &line);
                // clamping to `le` would rest the caret INSIDE the concealed
                // line (invisible caret); clamp to the first visible position
                // after it instead (which is where the caret came from)
                return if off >= le { next_visible(doc, ctx, le).min(len) } else { line.start };
            }
            return prev_line_end(doc, ctx, bi, &block, li);
        }
        let ranges = all_conceal_ranges(&block, &ctx.src);
        if let Some(r) = ranges.iter().find(|r| r.start <= cur && cur < r.end) {
            if cur > r.start {
                cur = r.start; // jump to the run's left edge and re-examine
                continue;
            }
            // cur == r.start: structural runs are crossed; inline runs are a
            // legitimate resting point (caret just before the marker)
            if run_is_structural(ctx, &block, r) {
                let p = doc.text.prev_grapheme_boundary(r.start);
                if p >= r.start {
                    // document start
                    return if off >= r.end { r.end.min(len) } else { r.start };
                }
                cur = p;
                continue;
            }
            return r.start;
        }
        return cur;
    }
}

/// Next offset whose byte is visible: one grapheme right, skipping concealed
/// runs. Marker-line prefixes and footnote labels snap to the content start,
/// table pipes to the next cell, fully concealed lines to the next line.
fn next_visible(doc: &Doc, ctx: &OpCtx, off: usize) -> usize {
    let len = doc.text.len();
    let mut cur = doc.text.next_grapheme_boundary(off);
    if cur <= off {
        return off; // off == len
    }
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 4096 {
            return cur.min(len);
        }
        if cur >= len {
            return len;
        }
        let (bi, block) = ctx.block_at(cur);
        let li = block.line_index_at(cur);
        let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
        if let Some(zone_end) = line_prefix_zone_end(ctx, &block, &line) {
            if cur >= line.start && cur < zone_end {
                return zone_end.min(len);
            }
        }
        if matches!(block.kind, BlockKind::Table { .. }) {
            let cells = table_line_cells(ctx, &block, &line);
            if !cells.is_empty() && !cells.iter().any(|c| c.start <= cur && cur <= c.end) {
                if let Some(c) = cells.iter().find(|c| c.start >= cur) {
                    return c.start.min(len);
                }
                for j in (li + 1)..block.lines.len() {
                    if let Some(c) = table_line_cells(ctx, &block, &block.lines[j]).first() {
                        return c.start.min(len);
                    }
                }
                return next_line_start(ctx, bi, &block, li);
            }
        }
        if line_fully_concealed(ctx, &block, &line) {
            return next_line_start(ctx, bi, &block, li);
        }
        let ranges = all_conceal_ranges(&block, &ctx.src);
        if let Some(r) = ranges.iter().find(|r| r.start <= cur && cur < r.end) {
            if run_is_structural(ctx, &block, r) {
                cur = r.end;
                continue;
            }
            return r.end.min(len);
        }
        return cur;
    }
}

/// When text is inserted on an empty line that directly follows a table row
/// (or at doc end right after a table), a reparse would absorb the line into
/// the table as a new row. Web editors keep a blank line between a table and
/// the following text, so the insert gets a leading newline (the separator).
fn table_separation_prefix(ctx: &OpCtx, at: usize) -> bool {
    let src = &ctx.src;
    let b = src.as_bytes();
    if at == 0 || at > src.len() {
        return false;
    }
    // the line at `at` must be empty (a blank line, or doc end)
    if at < src.len() && !matches!(b.get(at), Some(b'\n') | Some(b'\r')) {
        return false;
    }
    // `at` must be a line start (right after a newline)
    if !matches!(b.get(at - 1), Some(b'\n')) {
        return false;
    }
    // the previous line (ending at at-1) must be a table ROW line
    let prev_start = src[..at - 1].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let (_, pblock) = ctx.block_at(prev_start);
    if !matches!(pblock.kind, BlockKind::Table { .. }) {
        return false;
    }
    if let BlockKind::Table { delimiter, .. } = &pblock.kind {
        if prev_start >= delimiter.start && prev_start < delimiter.end {
            return false; // the delimiter row is not a data row
        }
    }
    pblock.lines.iter().any(|l| l.start == prev_start)
}

/// Snap an edit point (insertion caret) out of any structural zone or
/// concealed run, forward to the next editable position. Typing must never
/// land inside a hidden prefix, a table pipe, or a fence line, or the block
/// structure is corrupted.
pub fn snap_edit_point(ctx: &OpCtx, off: usize) -> usize {
    let len = ctx.src.len();
    let mut cur = off.min(len);
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 64 {
            return cur;
        }
        let (bi, block) = ctx.block_at(cur);
        let li = block.line_index_at(cur);
        let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
        if let Some(zone_end) = line_prefix_zone_end(ctx, &block, &line) {
            if cur >= line.start && cur < zone_end {
                cur = zone_end.min(len);
                continue;
            }
        }
        if matches!(block.kind, BlockKind::Table { .. }) && cur < block.range.end {
            let cells = table_line_cells(ctx, &block, &line);
            if !cells.is_empty() && !cells.iter().any(|c| c.start <= cur && cur <= c.end) {
                if cur <= cells[0].start {
                    cur = cells[0].start;
                    continue;
                }
                if let Some(c) = cells.iter().rev().find(|c| c.end < cur) {
                    cur = c.end;
                    continue;
                }
                if let Some(c) = cells.iter().find(|c| c.start > cur) {
                    cur = c.start;
                    continue;
                }
                cur = next_line_start(ctx, bi, &block, li);
                continue;
            }
        }
        if line_fully_concealed(ctx, &block, &line) {
            cur = next_line_start(ctx, bi, &block, li);
            continue;
        }
        // a callout's tag line has no editable position after the [!TAG]:
        // typing there would end the tag line, drop the callout styling on
        // re-parse and expose the raw tag — snap to the body line instead
        if let Some((_, tag)) = detect_callout(&ctx.src, &block) {
            if li == 0 && cur >= tag.end {
                cur = next_line_start(ctx, bi, &block, li);
                continue;
            }
        }
        // a caret inside (or at the end of) a hard break's trailing spaces
        // snaps BACKWARD, before the zone: inserting at the zone's end would
        // land between the spaces and the newline and silently downgrade the
        // hard break to a soft one — this must win over the generic
        // structural-run handling below (which snaps forward)
        if let Some(hz) = hard_break_zone(ctx, &block, &line) {
            if cur > hz.start && cur <= hz.end {
                return hz.start.min(len);
            }
        }
        let ranges = all_conceal_ranges(&block, &ctx.src);
        if let Some(r) = ranges.iter().find(|r| r.start <= cur && cur < r.end) {
            if run_is_structural(ctx, &block, r) {
                cur = r.end.min(len);
                continue;
            }
            return cur; // inline marker: a legitimate edit position
        }
        return cur;
    }
}

pub fn move_left(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    if !select && !sel.is_empty() {
        sel.collapse(sel.start());
        return;
    }
    let from = sel.head;
    let mut h = prev_visible(doc, ctx, from);
    if select {
        // extending a selection leftwards across a concealed INLINE marker:
        // land on the run's START so the selection keeps extending past the
        // invisible marker instead of stalling at its right edge. Structural
        // runs (line markers, pipes, fences) are left to prev_visible, which
        // stops at the visible side.
        let q = doc.text.prev_grapheme_boundary(from);
        if q < from {
            let ranges = conceal_at(ctx, q);
            if let Some(r) = ranges.iter().find(|r| r.start <= q && q < r.end) {
                let (_, blk) = ctx.block_at(r.start);
                let bline = blk.lines.get(blk.line_index_at(r.start)).cloned().unwrap_or(blk.range.clone());
                let zone = line_prefix_zone_end(ctx, &blk, &bline);
                let line_start_run = blk.lines.iter().any(|l| l.start == r.start);
                let in_zone = zone.map_or(false, |ze| r.start < ze);
                if line_start_run || in_zone {
                    // line-prefix marker (heading/list/quote): stop at its
                    // right edge (content start) — crossing it would put the
                    // concealed marker bytes into the selection
                    if r.end <= from {
                        h = r.end;
                    }
                } else if !run_is_structural(ctx, &blk, r) && r.start < from {
                    h = h.min(r.start);
                }
            }
        }
    }
    sel.head = h;
    if !select {
        sel.anchor = h;
    }
}

pub fn move_right(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    if !select && !sel.is_empty() {
        sel.collapse(sel.end());
        return;
    }
    let from = sel.head;
    let mut h = next_visible(doc, ctx, from);
    if select {
        // extending a selection rightwards must not swallow a concealed run
        // into the range: stop at the run's START (its visible side) when the
        // next grapheme lands inside it
        let q = doc.text.next_grapheme_boundary(from);
        if q > from && q < h {
            let ranges = conceal_at(ctx, q);
            if let Some(r) = ranges.iter().find(|r| r.start <= q && q < r.end) {
                if r.start >= from {
                    h = r.start;
                }
            }
        }
    }
    sel.head = h;
    if !select {
        sel.anchor = h;
    }
}

pub fn move_word_left(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    if !select && !sel.is_empty() {
        sel.collapse(sel.start());
        return;
    }
    let h = doc.text.prev_word_boundary(sel.head);
    // never land inside concealed markup: snap to the previous visible offset
    let (_, block) = ctx.block_at(h);
    let concealed = all_conceal_ranges(&block, &ctx.src);
    let h = if byte_hidden(&concealed, h) { prev_visible(doc, ctx, h) } else { h };
    sel.head = h;
    if !select {
        sel.anchor = h;
    }
}

pub fn move_word_right(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    if !select && !sel.is_empty() {
        sel.collapse(sel.end());
        return;
    }
    let h = doc.text.next_word_boundary(sel.head);
    // never land inside concealed markup: snap to the next visible offset
    let (_, block) = ctx.block_at(h);
    let concealed = all_conceal_ranges(&block, &ctx.src);
    let h = if byte_hidden(&concealed, h) { next_visible(doc, ctx, h) } else { h };
    sel.head = h;
    if !select {
        sel.anchor = h;
    }
}

pub fn move_line_start(_doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    let off = sel.head;
    let (bi, block) = ctx.block_at(off);
    let li = block.line_index_at(off);
    let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
    // Home lands on the first editable byte of the line: past a marker-line
    // prefix (heading `# `, list marker, quote `> `, footnote-def label),
    // into the first table cell, or past a fully concealed line
    let mut target = line.start;
    if let Some(zone_end) = line_prefix_zone_end(ctx, &block, &line) {
        target = zone_end;
    } else if matches!(block.kind, BlockKind::Table { .. }) {
        let cells = table_line_cells(ctx, &block, &line);
        if let Some(c) = cells.first() {
            target = c.start;
        } else {
            target = next_line_start(ctx, bi, &block, li);
        }
    } else {
        let ranges = conceal_at(ctx, target);
        if let Some(r) = ranges.iter().find(|r| r.start <= target && target < r.end) {
            target = r.end;
        }
    }
    if line_fully_concealed(ctx, &block, &line) {
        target = next_line_start(ctx, bi, &block, li);
    }
    // footnote definition: Home lands past the whole `[^label]: ` prefix
    if let Some(cs) = footnote_def_content_start(&ctx.src, &block, &line) {
        target = target.max(cs);
    }
    sel.head = target;
    if !select {
        sel.anchor = target;
    }
}

pub fn move_line_end(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    let off = sel.head;
    let (bi, block) = ctx.block_at(off);
    let li = block.line_index_at(off);
    let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
    let mut target = line_end_no_nl(&ctx.src, &line);
    // End inside a table row lands at the last cell's content end — never
    // past the closing pipe (typing there would add a phantom cell)
    if matches!(block.kind, BlockKind::Table { .. }) {
        let cells = table_line_cells(ctx, &block, &line);
        if let Some(c) = cells.last() {
            target = c.end;
        }
    }
    if line_fully_concealed(ctx, &block, &line) {
        target = prev_line_end(doc, ctx, bi, &block, li);
    }
    sel.head = target;
    if !select {
        sel.anchor = target;
    }
}

pub fn move_doc_start(doc: &Doc, sel: &mut Selection, ctx: &OpCtx, select: bool) {
    // snap to the first VISIBLE byte: a document starting with a concealed
    // prefix (e.g. "# ") must not strand the caret inside the marker
    let mut at = 0;
    let ranges = conceal_at(ctx, 0);
    if let Some(r) = ranges.iter().find(|r| r.start == 0) {
        at = r.end.min(doc.text.len());
    }
    sel.head = at;
    if !select { sel.anchor = at; }
}

pub fn move_doc_end(doc: &mut Doc, sel: &mut Selection, select: bool) {
    let e = doc.text.len();
    sel.head = e;
    if !select { sel.anchor = e; }
}

pub fn select_all(doc: &mut Doc, sel: &mut Selection) {
    sel.anchor = 0;
    sel.head = doc.text.len();
}

pub fn select_word(doc: &mut Doc, sel: &mut Selection, ctx: &OpCtx) {
    // double-click semantics: select up to the next whitespace on each side,
    // then trim concealed markup bytes at the edges so the selection covers
    // exactly the visible word ("**native**" -> "native", not "**native**")
    if let Some(w) = doc.text.ws_word_range_at(sel.head) {
        let (_, block) = ctx.block_at(w.start);
        // double-click on a rendered image selects the whole image construct
        // (its alt text is concealed — selecting it would select invisible bytes)
        let img = block.markers.iter().find(|m| {
            let is_img = m.kind == MarkerKind::Image
                || (m.kind == MarkerKind::Html
                    && crate::image::parse_img_tag(&ctx.src[m.range.clone()]).is_some());
            is_img && m.construct.start <= w.start && w.end <= m.construct.end
        });
        if let Some(m) = img {
            *sel = Selection::range(m.construct.start, m.construct.end);
            return;
        }
        let concealed = all_conceal_ranges(&block, &ctx.src);
        let mut s = w.start;
        let mut e = w.end;
        while let Some(r) = concealed.iter().find(|r| r.start <= s && s < r.end) {
            s = r.end;
        }
        while let Some(r) = concealed.iter().find(|r| r.start < e && e <= r.end) {
            e = r.start;
        }
        // a concealed marker strictly INSIDE the token (e.g. the `[^` of a
        // footnote ref glued to the previous word: "footnote[^1") cuts the
        // selection at the marker — never select invisible bytes
        if let Some(r) = concealed.iter().find(|r| r.start > s && r.end < e) {
            e = r.start;
        }
        // trim trailing punctuation ("end." -> "end"); internal punctuation
        // (URLs like https://x.org) is kept because the last char is a word char
        while e > s {
            let p = doc.text.prev_grapheme_boundary(e);
            let c = &ctx.src[p..e];
            if c.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                break;
            }
            e = p;
        }
        // trim leading punctuation too ("(paren" -> "paren"), symmetric; URLs
        // are unaffected because they begin with a letter
        while s < e {
            let n = doc.text.next_grapheme_boundary(s);
            let c = &ctx.src[s..n];
            if c.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                break;
            }
            s = n;
        }
        if s < e {
            *sel = Selection::range(s, e);
        } else {
            *sel = Selection::range(w.start, w.end);
        }
    }
}

/// Triple-click semantics: select the whole source line containing the
/// caret, excluding the trailing newline.
/// Select the whole block (paragraph / list item run / quote / ...) containing
/// the caret — quadruple-click behavior.
pub fn select_block(_doc: &Doc, sel: &mut Selection, ctx: &OpCtx) {
    let (_, block) = ctx.block_at(sel.head);
    let r = block.range.clone();
    let mut e = r.end;
    // exclude trailing newline(s) from the selection
    let b = ctx.src.as_bytes();
    while e > r.start && matches!(b.get(e - 1), Some(b'\n') | Some(b'\r')) {
        e -= 1;
    }
    // exclude the concealed prefix of the first line (heading #s, list
    // marker, quote >): the selection covers the block's visible content
    let le0 = line_end_no_nl(&ctx.src, &block.lines.first().cloned().unwrap_or(r.clone()));
    let s = scan_line_prefix(&ctx.src, r.start, le0).content_start().max(r.start);
    *sel = Selection::range(s, e);
}

pub fn select_line(_doc: &Doc, sel: &mut Selection, ctx: &OpCtx) {
    let src = &ctx.src;
    let head = sel.head.min(src.len());
    let mut ls = src[..head].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut le = src[ls..].find('\n').map(|i| ls + i).unwrap_or(src.len());
    // exclude a trailing \r as well
    if le > ls && src.as_bytes()[le - 1] == b'\r' {
        le -= 1;
    }
    // skip the concealed line prefix (heading #s, list marker, quote >):
    // triple-click selects the visible content, not the raw markers
    let prefix = scan_line_prefix(src, ls, le);
    ls = prefix.content_start().max(ls);
    *sel = Selection::range(ls, le);
}

// ---------------------------------------------------------------------------
// Insert / newline / delete
// ---------------------------------------------------------------------------

/// Insert text at the selection (replacing it). `\n` inside `text` goes through
/// structure-aware newline insertion (paste support).
/// Insert an image construct `![alt](url)` at the caret (used for drag & drop
/// of image files and the IMG toolbar button).
pub fn insert_image(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, alt: &str, url: &str) {
    delete_selection(doc, sel, ctx);
    let at = sel.head;
    let text = format!("![{alt}]({url})");
    doc.insert(at, &text);
    sel.collapse(at + text.len());
    ctx.refresh(doc);
}

/// Resize an image construct to `w`x`h` pixels. An inline `![alt](url)`
/// becomes `<img src alt width height>` (the only size carrier the renderer
/// honors — pulldown does not parse a `=WxH` suffix); an existing `<img>`
/// tag gets its width/height rewritten. Reference-style images (`![alt][r]`)
/// are left unchanged. One undo step.
pub fn set_image_size(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, construct: ByteRange, w: u32, h: u32) {
    let src = ctx.src.clone();
    if construct.start >= construct.end || construct.end > src.len() {
        return;
    }
    let text = src[construct.clone()].to_string();
    let esc = |v: &str| v.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
    let new: Option<String> = if text.starts_with('!') || text.starts_with('[') {
        // Markdown image (inline `![alt](url)` or reference `![alt][label]`).
        // A size cannot be stored in the Markdown URL (CommonMark destinations
        // cannot contain spaces, so `=WxH` would stop parsing as an image),
        // so the construct is rewritten as an `<img>` tag — valid inline HTML,
        // concealed in the view and rendered as a box. Reference-style
        // images resolve their URL through the parser's link_urls.
        crate::model::image_alt_range(&src, &construct).and_then(|alt_range| {
            let alt = esc(&src[alt_range]);
            let url = crate::model::construct_parts(&src, &construct)
                .map(|(_, u)| u)
                .or_else(|| ctx.parsed.link_urls.get(&construct.start).cloned())?;
            Some(format!("<img src=\"{}\" alt=\"{alt}\" width=\"{w}\" height=\"{h}\">", esc(&url)))
        })
    } else if text.trim_start().starts_with('<') {
        match crate::image::parse_img_tag(&text) {
            Some((u, _, _)) => {
                let alt = extract_attr(&text, "alt").map(|a| esc(&a)).unwrap_or_default();
                Some(format!("<img src=\"{}\" alt=\"{alt}\" width=\"{w}\" height=\"{h}\">", esc(&u)))
            }
            None => None,
        }
    } else {
        None // unknown construct: leave unchanged
    };
    if let Some(new) = new {
        doc.replace(construct.clone(), &new);
        sel.collapse(construct.start + new.len());
        ctx.refresh(doc);
    }
}

/// Extract an attribute value from a raw HTML tag (double/single/unquoted).
fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let pat = format!("{name}=");
    let i = lower.find(&pat)? + pat.len();
    let b = tag.as_bytes();
    let mut j = i;
    while j < b.len() && (b[j] as char).is_whitespace() {
        j += 1;
    }
    let q = b.get(j).copied();
    if q == Some(b'"') || q == Some(b'\'') {
        let qq = q.unwrap();
        let vs = j + 1;
        let mut ve = vs;
        while ve < b.len() && b[ve] != qq {
            ve += 1;
        }
        Some(tag[vs..ve].to_string())
    } else {
        let vs = j;
        let mut ve = vs;
        while ve < b.len() && !(b[ve] as char).is_whitespace() && b[ve] != b'>' {
            ve += 1;
        }
        Some(tag[vs..ve].to_string())
    }
}

/// Convert plain text to Markdown source that renders literally
/// ("paste as plain text" / paste-without-formatting): every ASCII
/// punctuation character that Markdown could interpret is backslash-escaped
/// (the escape backslash itself is concealed in the WYSIWYG view, so the
/// user sees the text exactly as pasted). Newlines are passed through
/// unchanged — `insert_text` applies the usual structure-aware newline
/// handling to them.
pub fn plain_text_to_source(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 8);
    for c in normalized.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Escape pipes that are not already escaped (`|` -> `\|`, but `\|` stays).
pub fn escape_unescaped_pipes(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'|' {
            // count the backslash run immediately before
            let mut bs = 0;
            let mut j = i;
            while j > 0 && b[j - 1] == b'\\' {
                bs += 1;
                j -= 1;
            }
            if bs % 2 == 0 {
                out.push('\\');
            }
        }
        // copy the UTF-8 char at i
        let ch_len = utf8_len_at(b, i);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn utf8_len_at(b: &[u8], i: usize) -> usize {
    let c = b[i];
    if c < 0x80 {
        1
    } else if c >> 5 == 0b110 {
        2
    } else if c >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

pub fn insert_text(doc: &mut Doc, sel: &mut Selection, text: &str, ctx: &mut OpCtx) {
    delete_selection(doc, sel, ctx);
    // Pasted text with newlines inside a table cell cannot contain raw
    // newlines (a table row is one line) — collapse them to spaces.
    let (_, block) = ctx.block_at(sel.head);
    let in_table = matches!(block.kind, BlockKind::Table { .. });
    let owned: String;
    let text: &str = if in_table {
        // a table row is one line: collapse newlines to spaces, and escape
        // unescaped pipes (`|` -> `\|`) so typed/pasted pipes don't split
        // the cell — the renderer conceals the backslash and shows `|`
        let t = text.replace("\r\n", " ").replace('\n', " ").replace('\r', " ");
        owned = escape_unescaped_pipes(&t);
        &owned
    } else {
        text
    };
    // normalize CRLF/CR to LF so pasted Windows text doesn't leave stray
    // carriage returns in the source
    let owned2: String;
    let text: &str = if text.contains('\r') {
        owned2 = text.replace("\r\n", "\n").replace('\r', "\n");
        &owned2
    } else {
        text
    };
    // Raw source splice: pasted Markdown renders as-is — a single newline is
    // a soft break (rendered as a continuation space), and only blank lines
    // make paragraph breaks. (Enter the key keeps its structure-aware 
    // semantics; this is paste.)
    // clamp: the selection delete above may have shrunk the doc below
    // sel.head, and Doc::insert clamps internally — the caret must use the
    // same clamped offset or it lands past the end of the source.
    let at = snap_edit_point(ctx, doc.text.clamp_boundary(sel.head));
    // typing on the empty line right after a table (or at doc end after a
    // trailing table) would be absorbed into the table as a row — separate
    // with a blank line, like web editors do
    let sep = table_separation_prefix(ctx, at);
    if !text.is_empty() {
        if sep && !text.starts_with('\n') {
            let owned3 = format!("
{text}");
            doc.insert(at, &owned3);
            sel.collapse(at + owned3.len());
        } else {
            doc.insert(at, text);
            sel.collapse(at + text.len());
        }
    }
    ctx.refresh(doc);
    // a URL followed by the just-inserted trailing whitespace becomes a link
    // — but only for single-line inserts (typing, or a one-line paste): a
    // multi-line paste is a raw source splice and must never rewrite any of
    // its lines (e.g. a pasted link-definition destination)
    if !text.contains('\n') && !text.contains('\r') && text.ends_with(' ') {
        maybe_autolink(doc, sel, ctx);
    }
}

/// Move the source range `from` to offset `to` (drag-to-move of a selection)
/// as a single raw splice. When the target is a table row, newlines in the
/// moved text collapse to spaces (a row is one line). The selection lands on
/// the moved text.
pub fn move_range(
    doc: &mut Doc,
    sel: &mut Selection,
    from: std::ops::Range<usize>,
    to: usize,
    ctx: &mut OpCtx,
) {
    if from.start >= from.end || from.end > doc.text.len() {
        return;
    }
    // Expand `from` to wholly cover any inline construct it intersects —
    // moving half of `**bold**` would orphan a delimiter at the source and
    // leak raw `*` at the destination.
    let mut from = from;
    {
        let (_, block) = ctx.block_at(from.start);
        for m in &block.markers {
            if !is_inline_marker(m.kind) {
                continue;
            }
            let c = &m.construct;
            if c.start < from.end && c.end > from.start && !(c.start >= from.start && c.end <= from.end) {
                from.start = from.start.min(c.start);
                from.end = from.end.max(c.end);
            }
        }
    }
    let mut text = doc.text.slice(from.clone());
    let to = to.min(doc.text.len());
    let (_, block) = ctx.block_at(to);
    if matches!(block.kind, BlockKind::Table { .. }) {
        text = text.replace('\n', " ");
    }
    let len = from.end - from.start;
    // `to` is in pre-delete coordinates; if it lies beyond the removed range,
    // it shifts down by the removed length
    let adj = if to >= from.end { to - len } else { to };
    doc.delete(from);
    doc.insert(adj, &text);
    sel.anchor = adj;
    sel.head = adj + text.len();
    ctx.refresh(doc);
}

/// When Enter splits a line inside inline constructs (bold/link/code/…), the
/// construct delimiters must be balanced on both halves, otherwise the
/// unbalanced markers render as visible raw text. Returns
/// (closing delimiters to insert before the break, opening delimiters to
/// insert after it). Empty when the split is not inside any construct.
fn split_inline_markers(src: &str, block: &Block, at: usize) -> (String, String) {
    let mut enclosed: Vec<&MarkerRange> = Vec::new();
    for m in &block.markers {
        if !is_inline_marker(m.kind) || !(m.construct.start < at && at < m.construct.end) {
            continue;
        }
        let ts = inline_text_start(&block.markers, &m.construct).unwrap_or(m.construct.start);
        let te = inline_text_end(&block.markers, &m.construct).unwrap_or(m.construct.end);
        if ts < at && at < te {
            enclosed.push(m);
        }
    }
    enclosed.sort_by_key(|m| m.construct.start); // outermost first
    enclosed.dedup_by(|a, b| a.construct.start == b.construct.start); // one entry per construct
    let mut close = String::new();
    for m in enclosed.iter().rev() {
        // innermost first
        let te = inline_text_end(&block.markers, &m.construct).unwrap_or(m.construct.end);
        close.push_str(&src[te..m.construct.end]);
    }
    let mut open = String::new();
    for m in &enclosed {
        // outermost first
        let ts = inline_text_start(&block.markers, &m.construct).unwrap_or(m.construct.start);
        open.push_str(&src[m.construct.start..ts]);
    }
    (close, open)
}

/// Structure-aware Enter (docs/plan.md §3: structure-aware Enter for
/// lists/quotes/tables/fences).
/// Newlines needed at `at` to create a paragraph break (exactly one blank
/// line between the halves): 2 normally, but only 1 when a newline already
/// follows the split point (caret at a line end) — otherwise unmerged blank
/// blocks would render two gaps for one Enter.
fn para_break_nl(src: &str, at: usize) -> &'static str {
    if src.as_bytes().get(at) == Some(&b'\n') { "\n" } else { "\n\n" }
}

pub fn insert_newline(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    delete_selection(doc, sel, ctx);
    let caret = sel.head;
    let (bi, block) = ctx.block_at(caret);
    let block_kind = block.kind.clone();
    let lines = block.lines.clone();
    let li = block.line_index_at(caret);
    let line = lines.get(li).cloned().unwrap_or(block.range.clone());
    let le = line_end_no_nl(&ctx.src, &line);
    let prefix = scan_line_prefix(&ctx.src, line.start, le);
    let content_start = prefix.range.end;
    // if the caret is inside the prefix (before content), split at the content
    // start instead — otherwise the newline lands inside the marker and the
    // copied prefix duplicates onto the original line
    let mut at = caret.max(content_start);
    // a caret inside a hard break's trailing spaces must not split them apart
    // (that would orphan the marker onto its own line) — break after the zone
    if let Some(hz) = hard_break_zone(ctx, &block, &line) {
        if at >= hz.start && at < le {
            at = le;
        }
    }

    // If the split point lies inside inline constructs (bold/link/...), the
    // delimiters must be balanced on both halves or the unbalanced markers
    // would render as visible raw text: insert the closing delimiters before
    // the break and the opening ones after it (web-editor behavior).
    let (close_ins, open_ins) = split_inline_markers(&ctx.src, &block, at);

    match &block_kind {
        BlockKind::CodeBlock { fenced, close_fence, .. } => {
            // Enter on an EMPTY line inside a fenced code block exits the
            // block (Typora behavior): close the fence above and land in a
            // fresh paragraph below
            let line_content = &ctx.src[line.start..le];
            let on_fence = line.start == block.range.start
                || close_fence.as_ref().map(|cf| line.start == cf.start).unwrap_or(false);
            if *fenced && !on_fence && line_content.trim().is_empty() {
                // Enter on an EMPTY line inside a fenced code block exits the
                // block (Typora behavior)
                let next_is_close = block
                    .lines
                    .get(li + 1)
                    .map(|nl| close_fence.as_ref().map(|cf| nl.start == cf.start).unwrap_or(false))
                    .unwrap_or(false);
                if next_is_close {
                    // already right above the closing fence: step past it
                    // into a fresh paragraph
                    let cf = close_fence.clone().unwrap();
                    let after = cf.end;
                    doc.insert(after, "\n");
                    sel.collapse(after + 1);
                } else {
                    // an empty line elsewhere inside the fence is just a
                    // blank code line — closing the fence here would push
                    // the following code lines out of the block
                    doc.insert(at, "\n");
                    sel.collapse(at + 1);
                }
                ctx.refresh(doc);
                return;
            }
            // auto-indent: carry the current line's leading whitespace onto
            // the new line (web-editor code behavior)
            let lead: String = ctx.src[line.start..at]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let mut ins = String::from("\n");
            ins.push_str(&lead);
            doc.insert(at, &ins);
            sel.collapse(at + ins.len());
        }
        BlockKind::Table { .. } => {
            table_enter(doc, sel, ctx, bi);
            return;
        }
        BlockKind::ListItem { .. } => {
            let empty_item = caret <= content_start && ctx.src[content_start..le].trim().is_empty();
            if empty_item {
                // exit the list: remove the marker token, then add a blank
                // line — a paragraph break needs one, otherwise the next
                // typed line stays a lazy continuation of the list item
                if let Some((mrange, _, task)) = prefix.list_marker() {
                    let mut r = mrange.clone();
                    if let Some(t) = task {
                        r.end = r.end.max(t.end);
                    }
                    doc.delete(r.clone());
                    ctx.refresh(doc);
                    let c = caret_after_delete(caret, &r);
                    doc.insert(c, "\n");
                    sel.collapse(c + 1);
                    ctx.refresh(doc);
                    return;
                }
            }
            // split the line, then give the new line the same marker
            doc.insert(at, &format!("{close_ins}\n"));
            let new_line_start = at + close_ins.len() + 1;
            let marker_text = match prefix.list_marker() {
                Some((_, ListKind::Bullet, _)) => "- ".to_string(),
                Some((_, ListKind::Ordered { delimiter, .. }, _)) => {
                    // number = current item index + 1 (renumbering fixes the rest)
                    let idx = match &block_kind {
                        BlockKind::ListItem { index, .. } => *index,
                        _ => 1,
                    };
                    format!("{}{} ", idx + 1, delimiter)
                }
                Some((_, ListKind::Task { .. }, _)) => "- [ ] ".to_string(),
                None => String::new(),
            };
            // copy the whole prefix (indent + quotes) onto the new line, with
            // the list marker regenerated (ordered items get index+1) — this
            // keeps nested items nested when Enter is pressed inside them;
            // re-open any inline constructs split by the break after the marker
            let mut insert = String::new();
            for t in &prefix.tokens {
                match t {
                    PrefixToken::ListMarker { .. } => insert.push_str(&marker_text),
                    _ => insert.push_str(&ctx.src[t.range()].to_string()),
                }
            }
            insert.push_str(&open_ins);
            if !insert.is_empty() {
                doc.insert(new_line_start, &insert);
                sel.collapse(new_line_start + insert.len());
            } else {
                sel.collapse(new_line_start);
            }
            ctx.refresh(doc);
            renumber_list(doc, sel, ctx, bi);
        }
        BlockKind::Heading { level } => {
            if lines.len() > 1 {
                // SETEXT heading (title line + `===`/`---` underline). Enter
                // must never split the underline into an ATX marker (that
                // would leave a dangling underline): mid-title Enter splits
                // into TWO setext headings (the first half gets a fresh
                // underline of matching length; the original underline serves
                // the second half); Enter at the title end or on the
                // underline line ends the heading into a new paragraph.
                if li == 0 && caret < le {
                    let title_len = caret.saturating_sub(content_start);
                    if title_len == 0 {
                        // Enter at the very start of a setext title: break off
                        // an empty paragraph above the heading — never emit a
                        // stray one-character underline
                        let nl = para_break_nl(&ctx.src, at);
                        doc.insert(at, &format!("{close_ins}{nl}{open_ins}"));
                        sel.collapse(at + close_ins.len() + nl.len() + open_ins.len());
                        ctx.refresh(doc);
                        return;
                    }
                    let underline = "=".repeat(title_len.max(1));
                    doc.insert(at, &format!("{close_ins}\n{underline}\n\n{open_ins}"));
                    sel.collapse(at + close_ins.len() + 1 + underline.len() + 2 + open_ins.len());
                } else {
                    let mut at2 = block.range.end;
                    let src = &ctx.src;
                    if at2 > 0 && src.as_bytes().get(at2 - 1) != Some(&b'\n') {
                        doc.insert(at2, "\n");
                        at2 += 1;
                    }
                    doc.insert(at2, &format!("{close_ins}\n{open_ins}"));
                    sel.collapse(at2 + close_ins.len() + 1 + open_ins.len());
                }
            } else if caret >= le {
                // Enter at the END of a heading ends it: the new line is a
                // PARAGRAPH — a paragraph break needs exactly one blank line
                let nl = para_break_nl(&ctx.src, at);
                // when the caret is at a line end the existing newline is the
                // second half of the paragraph break — land the caret AFTER it
                // (on the new paragraph's line), so typed text starts a new
                // paragraph instead of soft-breaking into the previous one
                let skip_nl = if ctx.src.as_bytes().get(at) == Some(&b'\n') { 1 } else { 0 };
                doc.insert(at, &format!("{close_ins}{nl}{open_ins}"));
                sel.collapse(at + close_ins.len() + nl.len() + skip_nl + open_ins.len());
            } else {
                // Enter in the MIDDLE (or at the start) of a heading splits it
                // into TWO headings of the same level (Typora behavior)
                let marker = format!("{} ", "#".repeat((*level).clamp(1, 6) as usize));
                doc.insert(at, &format!("{close_ins}\n{marker}{open_ins}"));
                sel.collapse(at + close_ins.len() + 1 + marker.len() + open_ins.len());
            }
        }
        BlockKind::FootnoteDef { .. } => {
            // Enter inside a footnote definition: the new line is indented 4
            // spaces so it stays a continuation of the definition
            // (CommonMark) instead of detaching into a stray paragraph
            doc.insert(at, &format!("{close_ins}\n    {open_ins}"));
            sel.collapse(at + close_ins.len() + 5 + open_ins.len());
        }
        BlockKind::Html => {
            // raw HTML blocks are multi-line blocks: Enter continues them
            // with a single newline (web-editor behavior)
            doc.insert(at, &format!("{close_ins}\n{open_ins}"));
            sel.collapse(at + close_ins.len() + 1 + open_ins.len());
        }
        BlockKind::Rule { .. } => {
            // Enter on a rule line: land on a fresh line right after the rule
            // (add a blank separator if content follows directly)
            let has_nl = ctx.src.as_bytes().get(le) == Some(&b'\n');
            let blank_after = has_nl && ctx.src.as_bytes().get(le + 1) == Some(&b'\n');
            if blank_after {
                sel.collapse(le + 1);
            } else if has_nl {
                doc.insert(le + 1, "\n"); // "---\ntext" -> "---\n\ntext"
                sel.collapse(le + 1);
            } else {
                doc.insert(le, "\n"); // "---" at EOF -> "---\n"
                sel.collapse(le + 1);
            }
        }
        _ => {
            // Paragraph / Blank / Html / FootnoteDef
            let has_quote = prefix.quotes().next().is_some();
            let content_empty = caret <= content_start && ctx.src[content_start..le].trim().is_empty();
            // Table auto-complete (web-editor parity): the caret at the end
            // of a line whose content starts with `|` but which is not a
            // table yet (no delimiter row follows) — insert the delimiter
            // row with a matching column count, so the table forms and
            // further Enters add body rows via the Table branch.
            if caret >= le && !has_quote && prefix.tokens.iter().all(|t| matches!(t, PrefixToken::Indent(_))) {
                let content = &ctx.src[content_start..le];
                if content.starts_with('|') && !content.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b' ' | b'\t')) {
                    let b = ctx.src.as_bytes();
                    let mut cols = 0usize;
                    let mut i = content_start;
                    while i < le {
                        if b[i] == b'|' {
                            let mut bs = 0;
                            let mut j = i;
                            while j > content_start && b[j - 1] == b'\\' {
                                bs += 1;
                                j -= 1;
                            }
                            if bs % 2 == 0 {
                                cols += 1;
                            }
                        }
                        i += 1;
                    }
                    // cells = unescaped pipe count, minus one when the line
                    // ends with a closing pipe (a line without a trailing
                    // pipe still has a final cell after the last pipe)
                    let mut end = le;
                    while end > content_start && (b[end - 1] == b' ' || b[end - 1] == b'\t') {
                        end -= 1;
                    }
                    let mut tbs = 0;
                    let mut tj = end - 1;
                    while tj > content_start && b[tj - 1] == 92u8 {
                        tbs += 1;
                        tj -= 1;
                    }
                    let trailing_pipe = end > content_start && b[end - 1] == b'|' && tbs % 2 == 0;
                    let cells = if trailing_pipe { cols.saturating_sub(1) } else { cols };
                    if cells >= 2 {
                        let mut delim = String::from("|");
                        for _ in 0..cells {
                            delim.push_str("---|");
                        }
                        doc.insert(at, "\n");
                        doc.insert(at + 1, &delim);
                        ctx.refresh(doc);
                        // web-editor behavior: the delimiter row is created
                        // AND a fresh empty body row is appended, with the
                        // caret in its first cell — leaving the caret at the
                        // end of the delimiter line would make the next typed
                        // `|` land there and get pipe-escaped (the block is a
                        // table now), corrupting the delimiter row
                        let (bi2, _) = ctx.block_at(at + 1);
                        if matches!(ctx.parsed.blocks[bi2].kind, BlockKind::Table { .. }) {
                            if let Some(mut grid) = table::parse_table(&ctx.src, &ctx.parsed.blocks[bi2]) {
                                table::add_row(&mut grid, 0);
                                replace_table(doc, ctx, bi2, &grid);
                                caret_to_cell(doc, sel, ctx, bi2, 1, 0);
                                ctx.refresh(doc);
                                return;
                            }
                        }
                        sel.collapse(at + 1 + delim.len());
                        ctx.refresh(doc);
                        return;
                    }
                }
            }
            if has_quote && content_empty && caret <= content_start {
                // exit the quote: remove one quote token (the first), then
                // add a blank line so the next typed line is a paragraph
                // outside the quote, not a lazy continuation of it
                if let Some(qr) = prefix.quotes().next().cloned() {
                    doc.delete(qr.clone());
                    ctx.refresh(doc);
                    let c = caret_after_delete(caret, &qr);
                    doc.insert(c, "\n");
                    sel.collapse(c + 1);
                    ctx.refresh(doc);
                    return;
                }
            }
            if has_quote {
                // quote continuation: a single newline keeps the quote going
                // (no blank line between quote lines)
                doc.insert(at, &format!("{close_ins}\n"));
                let new_line_start = at + close_ins.len() + 1;
                let mut insert = String::new();
                for t in &prefix.tokens {
                    insert.push_str(&ctx.src[t.range()].to_string());
                }
                insert.push_str(&open_ins);
                if !insert.is_empty() {
                    doc.insert(new_line_start, &insert);
                    sel.collapse(new_line_start + insert.len());
                    ctx.refresh(doc);
                    return;
                }
                sel.collapse(new_line_start);
            } else if prefix.tokens.is_empty() && ctx.src[line.start..le].trim().is_empty() {
                // caret on a blank line: Enter adds one more blank line
                // (runs of blank lines collapse to a single visual gap)
                doc.insert(at, "\n");
                sel.collapse(at + 1);
            } else {
                // plain paragraph content: Enter starts a NEW PARAGRAPH,
                // which in Markdown source is exactly one blank line
                let nl = para_break_nl(&ctx.src, at);
                // when the caret is at a line end the existing newline is the
                // second half of the paragraph break — land the caret AFTER it
                // (on the new paragraph's line), so typed text starts a new
                // paragraph instead of soft-breaking into the previous one
                let skip_nl = if ctx.src.as_bytes().get(at) == Some(&b'\n') { 1 } else { 0 };
                doc.insert(at, &format!("{close_ins}{nl}{open_ins}"));
                sel.collapse(at + close_ins.len() + nl.len() + skip_nl + open_ins.len());
            }
        }
    }
    ctx.refresh(doc);
}

/// Backspace: selection → delete; at content start → exit construct
/// (list marker / quote / heading, or outdent); at line start → merge with
/// the previous line; otherwise delete the previous grapheme.
pub fn delete_backward(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    if !sel.is_empty() {
        delete_selection(doc, sel, ctx);
        ctx.refresh(doc);
        return;
    }
    let caret = sel.head;
    let (_, block0) = ctx.block_at(caret);
    // setext heading at document start: Backspace at the title's very start
    // (caret == 0) still un-setexts — must be checked before the caret==0 return
    if caret == 0
        && matches!(block0.kind, BlockKind::Heading { .. })
        && block0.lines.len() > 1
    {
        let ul_start = block0.lines[1].start;
        let ul_end = block0.range.end;
        doc.delete(ul_start..ul_end);
        ctx.refresh(doc);
        sel.collapse(0);
        return;
    }
    if caret == 0 {
        return;
    }
    let (_, block) = ctx.block_at(caret);
    let li = block.line_index_at(caret);
    let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
    let le = line_end_no_nl(&ctx.src, &line);
    let prefix = scan_line_prefix(&ctx.src, line.start, le);
    let content_start = prefix.range.end;

    let has_marker = prefix.tokens.iter().any(|t| !matches!(t, PrefixToken::Indent(_)));
    if caret == line.start {
        // Backspace at the start of a RULE line removes the whole rule
        // (un-format), instead of merging into the previous line
        if let BlockKind::Rule { marker } = &block.kind {
            let start = marker.start.min(line.start);
            let mut end = block.range.end;
            if ctx.src.as_bytes().get(end) == Some(&b'\n') {
                end += 1;
            }
            doc.delete(start..end);
            ctx.refresh(doc);
            sel.collapse(start.min(doc.text.len()));
            return;
        }
        // setext heading: Backspace at the title's start removes the
        // underline line (un-setext), turning the block back into a paragraph
        if matches!(block.kind, BlockKind::Heading { .. })
            && block.lines.len() > 1
            && li == 0
            && caret <= content_start
        {
            let ul_end = block.range.end;
            let ul_start = block.lines[1].start;
            doc.delete(ul_start..ul_end);
            ctx.refresh(doc);
            sel.collapse(caret.min(doc.text.len()));
            return;
        }
        // never merge lines inside a table — that would fuse rows and
        // destroy the table structure. Also never merge a line that starts
        // with a concealed marker (the merge would corrupt the construct).
        if matches!(block.kind, BlockKind::Table { .. }) || has_marker {
            return;
        }
        // merge with previous line
        if caret > 0 && ctx.src.as_bytes().get(caret - 1) == Some(&b'\n') {
            // never merge across a concealed newline (e.g. the one after an
            // opening fence) — that would fuse the fence into the content
            let cranges = conceal_at(ctx, caret);
            if byte_hidden(&cranges, caret - 1) {
                sel.collapse(prev_visible(doc, ctx, caret));
                return;
            }
            // if the previous line ends in a hard break (two+ spaces or a
            // backslash before the newline), remove the whole break at once
            let b = ctx.src.as_bytes();
            let mut del_start = caret - 1;
            if caret >= 3 && b[caret - 2] == b' ' && b[caret - 3] == b' ' {
                del_start = caret - 3;
            } else if caret >= 2 && b[caret - 2] == b'\\' {
                del_start = caret - 2;
            }
            doc.delete(del_start..caret);
            sel.collapse(del_start);
            let is_item = matches!(block.kind, BlockKind::ListItem { .. });
            ctx.refresh(doc);
            // merging two list items changes the numbering of the rest
            if is_item {
                let bi = ctx.block_at(sel.head).0;
                renumber_list(doc, sel, ctx, bi);
            }
            return;
        }
        // previous char is not a newline (shouldn't happen at line start) — fall through to grapheme delete
    }

    // Backspace anywhere inside a footnote definition's concealed
    // `[^label]: ` prefix (Home lands past it) removes the whole prefix,
    // turning the def line into a plain paragraph
    if matches!(block.kind, BlockKind::FootnoteDef { .. }) && li == 0 {
        let mut del_end = line.start;
        for m in &block.markers {
            if m.kind == MarkerKind::Footnote && m.range.start >= line.start && m.range.end <= le + 1 {
                del_end = del_end.max(m.range.end);
            }
        }
        // swallow the whitespace after `]:` too
        let b = ctx.src.as_bytes();
        while del_end < le && matches!(b.get(del_end), Some(b' ') | Some(b'\t')) {
            del_end += 1;
        }
        if del_end > line.start && caret <= del_end {
            doc.delete(line.start..del_end);
            ctx.refresh(doc);
            sel.collapse(line.start);
            return;
        }
    }

    if caret == content_start && !prefix.tokens.is_empty() {
        // Hidden (concealed) markers cannot be deleted one character at a
        // time with Backspace. At the content start, Backspace instead removes
        // the construct (web-editor behavior): a nested list item outdents,
        // a top-level list item unlists, a heading un-headings, a quote
        // unquotes (one level per press). Fences are left alone.
        // Indented code: remove the 4-space indent (outdent to a paragraph).
        if matches!(block.kind, BlockKind::CodeBlock { fenced: false, .. })
            && prefix.tokens.iter().all(|t| matches!(t, PrefixToken::Indent(_)))
        {
            if let Some(PrefixToken::Indent(r)) = prefix.tokens.first() {
                let r = r.clone();
                let remove = r.len().min(4);
                doc.delete(r.start..r.start + remove);
                ctx.refresh(doc);
                sel.collapse(caret_after_delete(caret, &(r.start..r.start + remove)));
            }
            return;
        }
        if let Some((mrange, _kind, _task)) = prefix.list_marker() {
            let indent_before: usize = prefix
                .tokens
                .iter()
                .take_while(|t| !matches!(t, PrefixToken::ListMarker { .. }))
                .map(|t| match t {
                    PrefixToken::Indent(r) => r.len(),
                    _ => 0,
                })
                .sum();
            if indent_before >= 2 {
                if let Some(PrefixToken::Indent(r)) = prefix.tokens.iter().find(|t| matches!(t, PrefixToken::Indent(_))) {
                    let r = r.clone();
                    doc.delete(r.start..r.start + 2);
                    ctx.refresh(doc);
                    sel.collapse(caret_after_delete(caret, &(r.start..r.start + 2)));
                    let bi = ctx.block_at(sel.head).0;
                    renumber_list(doc, sel, ctx, bi);
                }
                return;
            }
            // unlist: delete the whole marker (bullet/number/task box + space)
            let r = mrange.clone();
            doc.delete(r.clone());
            sel.collapse(r.start);
            ctx.refresh(doc);
            let bi = ctx.block_at(sel.head).0;
            renumber_list(doc, sel, ctx, bi);
            return;
        }
        if let Some(tok) = prefix.tokens.iter().rev().find(|t| !matches!(t, PrefixToken::Indent(_))) {
            if matches!(tok, PrefixToken::Fence { .. }) {
                return; // leave code fences alone
            }
            let r = tok.range();
            doc.delete(r.clone());
            sel.collapse(r.start);
            ctx.refresh(doc);
        }
        return;
    }

    // backspace over an empty auto-pair deletes both characters — but only
    // when the opener is actually visible (a concealed fence backtick or
    // marker next to another delimiter must never look like a pair)
    let doc_len = doc.text.len();
    if sel.is_empty() && caret >= 1 && caret < doc_len {
        let b = ctx.src.as_bytes();
        if let Some(close) = closer_of(b[caret - 1] as char) {
            if b[caret] as char == close {
                let pranges = conceal_at(ctx, caret);
                if !byte_hidden(&pranges, caret - 1) {
                    doc.delete(caret - 1..caret + 1);
                    sel.collapse(caret - 1);
                    ctx.refresh(doc);
                    return;
                }
            }
        }
    }

    // inside a table, never delete a real (unescaped) separator pipe
    if matches!(block.kind, BlockKind::Table { .. }) && caret > line.start && ctx.src.as_bytes().get(caret - 1) == Some(&b'|') {
        let mut bs = 0;
        let mut j = caret - 1;
        while j > line.start && ctx.src.as_bytes().get(j - 1) == Some(&b'\\') {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 0 {
            return; // real separator pipe: protected
        }
        // escaped pipe `\|`: the visible `|` is ONE character — delete the
        // backslash and the pipe together, not the pipe alone
        doc.delete(j..caret);
        sel.collapse(j);
        ctx.refresh(doc);
        return;
    }
    // backspace between the backslash and the pipe of an escaped pipe: delete
    // both, or the remaining `|` becomes an unescaped separator
    if matches!(block.kind, BlockKind::Table { .. })
        && caret > line.start
        && ctx.src.as_bytes().get(caret - 1) == Some(&b'\\')
        && ctx.src.as_bytes().get(caret) == Some(&b'|')
    {
        doc.delete(caret - 1..caret + 1);
        sel.collapse(caret - 1);
        ctx.refresh(doc);
        return;
    }

    let ranges = conceal_at(ctx, caret);
    let p = doc.text.prev_grapheme_boundary(caret);
    if byte_hidden(&ranges, p) {
        // hidden (concealed) characters cannot be deleted: skip the caret
        // over the invisible run instead — unless the caret is exactly at
        // the text start of an inline construct, in which case Backspace
        // un-formats the construct (removes its markers, keeps the text),
        // which is the web-editor behavior
        if let Some(m) = block.markers.iter().find(|m| {
            inline_text_start(&block.markers, &m.construct) == Some(caret)
        }) {
            let c = m.construct.clone();
            let mut to_delete: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|mm| mm.construct == c)
                .map(|mm| mm.range.clone())
                .collect();
            to_delete.sort_by_key(|r| r.start);
            for r in to_delete.iter().rev() {
                doc.delete(r.clone());
                sel.collapse(caret_after_delete(caret, r));
            }
            ctx.refresh(doc);
            return;
        }
        sel.collapse(prev_visible(doc, ctx, caret));
        return;
    }
    doc.delete(p..caret);
    sel.collapse(p);
    ctx.refresh(doc);
}

/// Text-start offset of an inline construct: the end of its first (opening)
/// marker — e.g. `**` in `**bold**` ends at the `b`. None for non-inline
/// markers (block prefixes, hard breaks, link defs).
fn inline_text_start(markers: &[MarkerRange], construct: &ByteRange) -> Option<usize> {
    markers
        .iter()
        .filter(|m| &m.construct == construct)
        .min_by_key(|m| m.range.start)
        .filter(|m| is_inline_marker(m.kind))
        .map(|m| m.range.end)
}

/// Text-end offset of an inline construct: the start of its last (closing)
/// marker — e.g. the second `**` in `**bold**` starts at the end of `bold`.
fn inline_text_end(markers: &[MarkerRange], construct: &ByteRange) -> Option<usize> {
    markers
        .iter()
        .filter(|m| &m.construct == construct)
        .max_by_key(|m| m.range.end)
        .filter(|m| is_inline_marker(m.kind))
        .map(|m| m.range.start)
}

fn is_inline_marker(kind: MarkerKind) -> bool {
    matches!(
        kind,
        MarkerKind::Strong | MarkerKind::Emphasis | MarkerKind::Strikethrough
            | MarkerKind::Code | MarkerKind::Link | MarkerKind::Image
            | MarkerKind::Html | MarkerKind::Footnote
    )
}

/// Delete forward (mirror of backspace; at an inline construct's text end it
/// un-formats the construct).
pub fn delete_forward(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    if !sel.is_empty() {
        delete_selection(doc, sel, ctx);
        ctx.refresh(doc);
        return;
    }
    let caret = sel.head;
    let len = doc.text.len();
    if caret >= len {
        return;
    }
    let (_, block) = ctx.block_at(caret);
    // Delete on a code fence line is a no-op (Backspace at a block's start
    // already is) — otherwise it eats the concealed fence and then the code
    // content after it
    if let BlockKind::CodeBlock { open_fence, .. } = &block.kind {
        if caret >= open_fence.start && caret <= open_fence.end {
            return;
        }
    }
    let li = block.line_index_at(caret);
    let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
    let le = line_end_no_nl(&ctx.src, &line);
    if caret == le {
        // never merge lines inside a table (would fuse header/delimiter/rows)
        if matches!(block.kind, BlockKind::Table { .. }) {
            return;
        }
        // at end of line content: delete the newline (merge next line up)
        if le < len && ctx.src.as_bytes().get(le) == Some(&b'\n') {
            let ns = le + 1;
            if ns < len {
                // never pull a table row or a code fence up into this line
                let (_, nblock) = ctx.block_at(ns);
                if matches!(nblock.kind, BlockKind::Table { .. }) {
                    return;
                }
                // half-open match: line ranges include the trailing newline,
                // so an inclusive `ns <= l.end` would match the PREVIOUS line
                // at a boundary and scan_line_prefix would see start > end
                let nline = nblock
                    .lines
                    .iter()
                    .find(|l| ns >= l.start && ns < l.end)
                    .cloned();
                let nline_end = nline
                    .as_ref()
                    .map(|l| line_end_no_nl(&ctx.src, l))
                    .unwrap_or(ns);
                // never merge into a fully concealed line (a setext underline
                // would fuse into the title text and destroy the heading)
                if let Some(nl) = &nline {
                    if line_fully_concealed(ctx, &nblock, nl) {
                        return;
                    }
                }
                let prefix = scan_line_prefix(&ctx.src, ns, nline_end);
                if prefix.tokens.iter().any(|t| matches!(t, PrefixToken::Fence { .. })) {
                    return;
                }
                let end = prefix.content_start().max(ns).min(len);
                // the next line starts with a concealed marker (heading #,
                // list marker, quote >) — possibly after visible indent, so
                // test the WHOLE prefix range, not just its first byte: join
                // the blocks the WYSIWYG way, deleting the newline AND the
                // hidden prefix, so the next line's content merges into this
                // line without exposing the raw markers (ProseMirror join)
                let prefix_hidden = (ns..end).any(|i| byte_hidden(&conceal_at(ctx, i), i));
                if prefix_hidden {
                    doc.delete(le..end);
                    sel.collapse(caret);
                    ctx.refresh(doc);
                    return;
                }
            }
            doc.delete(le..le + 1);
            sel.collapse(caret);
            let is_item = matches!(block.kind, BlockKind::ListItem { .. });
            ctx.refresh(doc);
            if is_item {
                let bi = ctx.block_at(sel.head).0;
                renumber_list(doc, sel, ctx, bi);
            }
            return;
        }
    }
    // inside a table, never delete a real (unescaped) separator pipe
    if matches!(block.kind, BlockKind::Table { .. }) && ctx.src.as_bytes().get(caret) == Some(&b'|') {
        let mut bs = 0;
        let mut j = caret;
        while j > line.start && ctx.src.as_bytes().get(j - 1) == Some(&b'\\') {
            bs += 1;
            j -= 1;
        }
        if bs % 2 == 0 {
            return; // real separator pipe: protected
        }
        // escaped pipe `\|`: delete backslash + pipe together
        let n = doc.text.next_grapheme_boundary(caret + 1);
        doc.delete(j..n);
        sel.collapse(j);
        ctx.refresh(doc);
        return;
    }

    let ranges = conceal_at(ctx, caret);
    let n = doc.text.next_grapheme_boundary(caret);
    if byte_hidden(&ranges, n) {
        // mirror of backspace: at the text end of an inline construct, Delete
        // un-formats the construct (removes its markers, keeps the text)
        if let Some(m) = block.markers.iter().find(|m| {
            inline_text_end(&block.markers, &m.construct) == Some(caret)
        }) {
            let c = m.construct.clone();
            let mut to_delete: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|mm| mm.construct == c)
                .map(|mm| mm.range.clone())
                .collect();
            to_delete.sort_by_key(|r| r.start);
            for r in to_delete.iter().rev() {
                doc.delete(r.clone());
                sel.collapse(caret_after_delete(caret, r));
            }
            ctx.refresh(doc);
            return;
        }
        // hidden (concealed) characters cannot be deleted: skip the caret
        // past the invisible run instead
        sel.collapse(next_visible(doc, ctx, caret));
        return;
    }
    doc.delete(caret..n);
    sel.collapse(caret);
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Inline formatting toggles
// ---------------------------------------------------------------------------

fn find_construct(markers: &[MarkerRange], kind: MarkerKind, off: usize) -> Option<MarkerRange> {
    markers
        .iter()
        .filter(|m| m.kind == kind)
        .find(|m| m.construct.start <= off && off <= m.construct.end)
        .cloned()
}

/// Toggle a symmetric inline marker around range `[s, e)` inside a single
/// block. Returns the new selection range and the edits applied (in original
/// coordinates) so callers can shift an outer selection.
fn toggle_marker_range(
    doc: &mut Doc,
    s: usize,
    e: usize,
    marker: &str,
    kind: MarkerKind,
    ctx: &mut OpCtx,
) -> (usize, usize, Vec<(usize, usize, usize)>) {
    let src = ctx.src.clone();
    let mlen = marker.len();
    // clamp to char boundaries: callers (and the fuzzer) may hand us raw byte
    // offsets that land mid-char
    let s = if src.is_char_boundary(s) { s } else { doc.text.prev_grapheme_boundary(s) };
    let e = if src.is_char_boundary(e) { e } else { doc.text.prev_grapheme_boundary(e) };
    // selection strictly INSIDE a construct of this kind: split the
    // construct around the selection so only the selection loses the style
    // (e.g. "**aa bb cc**" with "bb" selected -> "**aa **bb** cc**")
    let (_, block) = ctx.block_at(s);
    if let Some(m) = find_construct(&block.markers, kind, s) {
        // split only when the selection is strictly INSIDE the content
        // (selecting the whole content or the whole construct unwraps)
        let cs = m.construct.start + mlen;
        let ce = m.construct.end.saturating_sub(mlen);
        // split when the selection lies inside the content, even if it touches
        // one edge (e.g. the last word before the closing marker); only a
        // selection covering the WHOLE content (or more) unwraps
        if cs <= s && e <= ce && !(s == cs && e == ce) {
            // Expand the plain range over adjacent whitespace (except for
            // code spans, whose backtick runs pair by length): a delimiter
            // touching a word on the inner side pairs as NESTED emphasis
            // ("**aa **bb** cc**" renders all-bold), while whitespace-flanked
            // delimiters pair as siblings ("**aa** bb **cc**").
            let (mut s2, mut e2) = (s, e);
            if marker != "`" {
                let bytes = src.as_bytes();
                while s2 > cs && s2 - 1 < bytes.len() && (bytes[s2 - 1] as char).is_whitespace() {
                    s2 -= 1;
                }
                while e2 < ce && e2 < bytes.len() && (bytes[e2] as char).is_whitespace() {
                    e2 += 1;
                }
                if s2 <= cs {
                    s2 = s;
                }
                if e2 >= ce {
                    e2 = e;
                }
            }
            // Interior selection: close the left part at s2, reopen at e2
            // (two inserts, original markers stay). When the selection touches
            // the content's left edge, the original OPENING marker is deleted
            // instead (inserting at cs would produce a nested `****` run);
            // symmetrically for the right edge and the closing marker.
            let mut edits: Vec<(usize, usize, usize)> = Vec::new();
            let opening = block.markers.iter().find(|mm| {
                mm.kind == kind && mm.construct == m.construct && mm.range.end == cs
            }).map(|mm| mm.range.clone());
            let closing = block.markers.iter().find(|mm| {
                mm.kind == kind && mm.construct == m.construct && mm.range.start == ce
            }).map(|mm| mm.range.clone());
            // reuse the construct's own delimiter (`_` vs `*`, `~~`, ...) so the
            // split markers pair with the right character class
            let mk: String = opening
                .as_ref()
                .map(|r| src[r.start..r.end].to_string())
                .unwrap_or_else(|| marker.to_string());
            let mklen = mk.len();
            if s2 == cs {
                if let Some(r) = &opening {
                    edits.push((r.start, r.end - r.start, 0));
                }
            } else {
                edits.push((s2, 0, mklen));
            }
            if e2 == ce {
                if let Some(r) = &closing {
                    edits.push((r.start, r.end - r.start, 0));
                }
            } else {
                edits.push((e2, 0, mklen));
            }
            // apply highest offset first so lower offsets stay valid
            let mut apply = edits.clone();
            apply.sort_by_key(|e| e.0);
            for (at, del, ins) in apply.iter().rev() {
                if *del > 0 {
                    doc.delete(*at..at + del);
                }
                if *ins > 0 {
                    doc.insert(*at, &mk);
                }
            }
            // the selection covers the closing marker inserted at s2 but not
            // the reopening marker at e2: map s2 past its insert, e2 before it
            let shift_before = |o: usize| -> usize {
                let mut shift = 0i64;
                for &(at, del, ins) in &edits {
                    if at + del <= o && !(del == 0 && at == o) {
                        shift += ins as i64 - del as i64;
                    }
                }
                ((o as i64) + shift).max(0) as usize
            };
            let ns = map_point(s2, &edits);
            let ne = shift_before(e2);
            return (ns, ne, edits);
        }
    }
    // the range is fully covered by construct(s) of this kind -> unwrap them
    // all (e.g. select-all on a bold line toggles the bold off)
    let mut constructs: Vec<ByteRange> = block
        .markers
        .iter()
        .filter(|m| m.kind == kind && m.construct.start < e && m.construct.end > s)
        .map(|m| m.construct.clone())
        .collect();
    constructs.sort_by_key(|c| c.start);
    constructs.dedup();
    if !constructs.is_empty() {
        let mut pos = s;
        for c in &constructs {
            if c.start > pos {
                break;
            }
            pos = pos.max(c.end);
        }
        if pos >= e {
            let mut ms: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|m| m.kind == kind && constructs.iter().any(|c| *c == m.construct))
                .map(|m| m.range.clone())
                .collect();
            ms.sort_by_key(|r| r.start);
            let mut edits: Vec<(usize, usize, usize)> = Vec::new();
            for r in ms.iter().rev() {
                doc.delete(r.clone());
                edits.push((r.start, r.end - r.start, 0));
            }
            let ns = map_point(s, &edits);
            let ne = map_point(e, &edits);
            return (ns, ne, edits);
        }
    }
    // unwrap if the selection is immediately surrounded by the marker, OR
    // if the selection itself is the whole construct including its markers
    // (boundary guards: with multibyte text, s-mlen can land mid-char)
    // a marker char adjacent to another marker char is part of a LONGER run
    // (`**`), not a single-marker delimiter — don't unwrap across it (that
    // would turn `**bold**` + italic into `*bold*`, losing the bold)
    let mc = marker.as_bytes()[0];
    let not_run_before = |at: usize| at == 0 || src.as_bytes()[at - 1] != mc;
    let not_run_after = |at: usize| at >= src.len() || src.as_bytes()[at] != mc;
    let outer = s >= mlen
        && e + mlen <= src.len()
        && src.is_char_boundary(s - mlen)
        && src.is_char_boundary(e + mlen)
        && &src[s - mlen..s] == marker
        && &src[e..e + mlen] == marker
        && not_run_before(s - mlen)
        && not_run_after(e + mlen);
    let inner = e - s >= 2 * mlen
        && src.is_char_boundary(s + mlen)
        && src.is_char_boundary(e - mlen)
        && &src[s..s + mlen] == marker
        && &src[e - mlen..e] == marker
        && not_run_after(s + mlen)
        && not_run_before(e - mlen);
    if outer {
        doc.delete(e..e + mlen);
        doc.delete(s - mlen..s);
        (s - mlen, e - mlen, vec![(e, mlen, 0), (s - mlen, mlen, 0)])
    } else if inner {
        doc.delete(e - mlen..e);
        doc.delete(s..s + mlen);
        (s, e - 2 * mlen, vec![(e - mlen, mlen, 0), (s, mlen, 0)])
    } else {
        doc.insert(e, marker);
        doc.insert(s, marker);
        (s + mlen, e + mlen, vec![(e, 0, mlen), (s, 0, mlen)])
    }
}

/// Toggle a symmetric inline marker (`**`, `*`, `~~`, backtick) around the
/// selection (or the word at the caret; or insert an empty pair). A selection
/// spanning several blocks is styled block by block.
pub fn toggle_marker(doc: &mut Doc, sel: &mut Selection, marker: &str, kind: MarkerKind, ctx: &mut OpCtx) {
    let (s, e) = (sel.start(), sel.end());
    if s != e {
        // blocks intersecting the selection, snapshotted by RANGE START (not
        // index): edits are applied last-to-first and the context is refreshed ONCE
        // after the loop (a per-block reparse made select-all+bold quadratic in
        // the document size). Blocks before the current edit point keep their
        // ranges (the parser is left-to-right), so a saved start still identifies
        // the block, and the stale ctx is only ever read at offsets <= the edit.
        let mut brs: Vec<std::ops::Range<usize>> = Vec::new();
        let mut any_table = false;
        for b in &ctx.parsed.blocks {
            if b.range.start < e && b.range.end > s {
                if matches!(b.kind, BlockKind::Table { .. }) {
                    any_table = true;
                }
                brs.push(b.range.clone());
            }
        }
        if brs.len() > 1 || any_table {
            // per-block application, last-to-first so original offsets stay valid
            let mut all_edits: Vec<(usize, usize, usize)> = Vec::new();
            for br in brs.iter().rev() {
                let Some(bi) = ctx.parsed.blocks.iter().position(|b| b.range.start == br.start) else {
                    continue;
                };
                let b = &ctx.parsed.blocks[bi];
                // never style inside code blocks or raw HTML — both are literal
                if matches!(b.kind, BlockKind::CodeBlock { .. } | BlockKind::Html) {
                    continue;
                }
                // a table is styled CELL by CELL: wrapping the raw range would
                // put markers around the pipes/delimiter and destroy the table
                if matches!(b.kind, BlockKind::Table { .. }) {
                    if let Some(grid) = table::parse_table(&ctx.src, b) {
                        let mut cells: Vec<(usize, usize)> = Vec::new();
                        for row in &grid.rows {
                            for cell in row {
                                let cs = cell.content.start.max(s);
                                let ce = cell.content.end.min(e);
                                if cs < ce {
                                    cells.push((cs, ce));
                                }
                            }
                        }
                        for (cs, ce) in cells.iter().rev() {
                            let (_, _, edits) = toggle_marker_range(doc, *cs, *ce, marker, kind, ctx);
                            all_edits.extend(edits);
                        }
                        continue;
                    }
                }
                let blines = b.lines.clone();
                if blines.len() > 1 {
                    // multi-line block (loose list / quote run): wrap each
                    // content line separately — wrapping the whole block range
                    // would put markers around inner blank lines / newlines.
                    // Last-to-first so each edit leaves the earlier lines'
                    // offsets untouched.
                    for l in blines.iter().rev() {
                        let le = line_end_no_nl(&ctx.src, l);
                        if le <= l.start {
                            continue; // blank line inside the block
                        }
                        let prefix = scan_line_prefix(&ctx.src, l.start, le);
                        let ls = s.max(prefix.range.end.max(l.start));
                        let le2 = e.min(le);
                        if ls >= le2 {
                            continue;
                        }
                        let (_, _, edits) = toggle_marker_range(doc, ls, le2, marker, kind, ctx);
                        all_edits.extend(edits);
                    }
                    continue;
                }
                let first_line = b.lines.first().cloned().unwrap_or(b.range.clone());
                let last_line = b.lines.last().cloned().unwrap_or(b.range.clone());
                let first_le = line_end_no_nl(&ctx.src, &first_line);
                let last_le = line_end_no_nl(&ctx.src, &last_line);
                let prefix = scan_line_prefix(&ctx.src, first_line.start, first_le);
                let mut bs = s.max(b.range.start);
                let mut be = e.min(b.range.end);
                // never wrap the line's concealed prefix marker or the newline
                if bs <= prefix.range.start {
                    bs = prefix.range.end;
                }
                if be >= b.range.end || be > last_le {
                    be = last_le;
                }
                if bs >= be {
                    continue;
                }
                let (_, _, edits) = toggle_marker_range(doc, bs, be, marker, kind, ctx);
                all_edits.extend(edits);
            }
            sel.anchor = map_point(sel.anchor, &all_edits);
            sel.head = map_point(sel.head, &all_edits);
            ctx.refresh(doc);
            return;
        }
        // single block: clamp the range to the block's visible content so a
        // selection covering the whole line never wraps the concealed prefix
        // (heading `# `, list marker, quote `> `) — same rule as the
        // multi-block path above
        let (_, b) = ctx.block_at(s);
        // never style inside code blocks or raw HTML — both are literal
        if matches!(b.kind, BlockKind::CodeBlock { .. } | BlockKind::Html) {
            *sel = Selection::range(s, e);
            ctx.refresh(doc);
            return;
        }
        let first_line = b.lines.first().cloned().unwrap_or(b.range.clone());
        let last_line = b.lines.last().cloned().unwrap_or(b.range.clone());
        let first_le = line_end_no_nl(&ctx.src, &first_line);
        let last_le = line_end_no_nl(&ctx.src, &last_line);
        let prefix = scan_line_prefix(&ctx.src, first_line.start, first_le);
        let mut bs = s.max(b.range.start);
        let mut be = e.min(b.range.end);
        if bs <= prefix.range.start {
            bs = prefix.range.end;
        }
        if be >= b.range.end || be > last_le {
            be = last_le;
        }
        if bs >= be {
            *sel = Selection::range(s, e);
            ctx.refresh(doc);
            return;
        }
        let (ns, ne, _edits) = toggle_marker_range(doc, bs, be, marker, kind, ctx);
        *sel = Selection::range(ns, ne);
    } else {
        // empty selection: unwrap the construct containing the caret, else
        // wrap the word, else insert an empty pair with the caret inside
        let (_, block) = ctx.block_at(s);
        // code blocks and raw HTML are literal: inline toggles are no-ops
        if matches!(block.kind, BlockKind::CodeBlock { .. } | BlockKind::Html) {
            return;
        }
        // never insert inside a concealed line prefix (heading `# `, list
        // marker, quote `> `): clamp the caret to the line's content start so
        // the marker pair wraps content, not the prefix
        let li = block.line_index_at(s);
        let line = block.lines.get(li).cloned().unwrap_or(block.range.clone());
        let le = line_end_no_nl(&ctx.src, &line);
        let prefix = scan_line_prefix(&ctx.src, line.start, le);
        let s = if s >= line.start && s <= prefix.range.end {
            prefix.range.end.min(le)
        } else {
            s
        };
        if let Some(m) = find_construct(&block.markers, kind, s) {
            let mut ms: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|mm| mm.construct == m.construct && mm.kind == kind)
                .map(|mm| mm.range.clone())
                .collect();
            // delete from the end so offsets stay valid
            ms.sort_by_key(|r| r.start);
            for r in ms.iter().rev() {
                doc.delete(r.clone());
            }
            // shift the caret by the marker bytes deleted before it
            let before: usize = ms.iter().filter(|r| r.end <= s).map(|r| r.end - r.start).sum();
            *sel = Selection::caret(s.saturating_sub(before).min(doc.text.len()));
        } else if let Some(w) = doc.text.word_range_at(s) {
            doc.insert(w.end, marker);
            doc.insert(w.start, marker);
            *sel = Selection::range(w.start + marker.len(), w.end + marker.len());
        } else {
            let pair = format!("{}{}", marker, marker);
            doc.insert(s, &pair);
            *sel = Selection::caret(s + marker.len());
        }
    }
    ctx.refresh(doc);
}

pub fn toggle_strong(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    toggle_marker(doc, sel, "**", MarkerKind::Strong, ctx);
}

pub fn toggle_emphasis(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    toggle_marker(doc, sel, "*", MarkerKind::Emphasis, ctx);
}

pub fn toggle_strikethrough(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    toggle_marker(doc, sel, "~~", MarkerKind::Strikethrough, ctx);
}

pub fn toggle_inline_code(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    // pick a backtick run that does not collide with the content
    let (s, e) = (sel.start(), sel.end());
    let content = &ctx.src[s..e];
    let marker = if content.contains('`') { "``" } else { "`" };
    toggle_marker(doc, sel, marker, MarkerKind::Code, ctx);
}

/// Toggle a link around the selection with `url`. Unwraps if the selection
/// is exactly a link's text.
pub fn toggle_link(doc: &mut Doc, sel: &mut Selection, url: &str, ctx: &mut OpCtx) {
    let _src = ctx.src.clone();
    let (s, e) = (sel.start(), sel.end());
    if s != e {
        let (_, block) = ctx.block_at(s);
        // a table is linked CELL by CELL: wrapping a range that spans pipes
        // would put raw `|` inside the link text and re-split the row
        if matches!(block.kind, BlockKind::Table { .. }) {
            if let Some(grid) = table::parse_table(&ctx.src, &block) {
                let mut cells: Vec<(usize, usize)> = Vec::new();
                for row in &grid.rows {
                    for cell in row {
                        let cs = cell.content.start.max(s);
                        let ce = cell.content.end.min(e);
                        if cs < ce {
                            cells.push((cs, ce));
                        }
                    }
                }
                if !cells.is_empty() {
                    let tail = format!("]({})", escape_unescaped_pipes(url));
                    let mut edits: Vec<(usize, usize, usize)> = Vec::new();
                    // last-to-first so earlier offsets stay valid
                    for (cs, ce) in cells.iter().rev() {
                        // refuse sub-ranges that partially overlap an existing
                        // link/image construct in this cell
                        let (_, cb) = ctx.block_at(*cs);
                        let hits = cb.markers.iter().any(|m| {
                            (m.kind == MarkerKind::Link || m.kind == MarkerKind::Image)
                                && m.construct.start < *ce
                                && m.construct.end > *cs
                        });
                        if hits {
                            continue;
                        }
                        doc.insert(*ce, &tail);
                        doc.insert(*cs, "[");
                        edits.push((*ce, 0, tail.len()));
                        edits.push((*cs, 0, 1));
                    }
                    sel.anchor = map_point(sel.anchor, &edits);
                    sel.head = map_point(sel.head, &edits);
                    ctx.refresh(doc);
                    return;
                }
            }
        }
        let is_link_text = block.markers.iter().any(|m| {
            m.kind == MarkerKind::Link
                && m.construct.start <= s
                && m.construct.end >= e
                && {
                    // selection covers exactly the link text: text between markers
                    let inner: Vec<&MarkerRange> = block
                        .markers
                        .iter()
                        .filter(|mm| mm.construct == m.construct && mm.kind == MarkerKind::Link)
                        .collect();
                    let text_start = inner.iter().map(|mm| mm.range.end).min().unwrap_or(m.construct.start);
                    let text_end = inner.iter().map(|mm| mm.range.start).max().unwrap_or(m.construct.end);
                    text_start == s && text_end == e
                }
        });
        // a selection that intersects a link/image construct without being
        // exactly its text must not be wrapped — inserting `[` / `](url)`
        // inside or across the construct corrupts the source (e.g. selecting
        // `nk](ht` inside `[my link](https://x.example)`). Refuse instead.
        let hits_construct = block.markers.iter().any(|m| {
            (m.kind == MarkerKind::Link || m.kind == MarkerKind::Image)
                && m.construct.start < e
                && m.construct.end > s
        });
        if is_link_text {
            let m = find_construct(&block.markers, MarkerKind::Link, s).unwrap();
            let ms: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|mm| mm.construct == m.construct && mm.kind == MarkerKind::Link)
                .map(|mm| mm.range.clone())
                .collect();
            let mut ms = ms;
            ms.sort_by_key(|r| r.start);
            for r in ms.iter().rev() {
                doc.delete(r.clone());
            }
            let before: usize = ms.iter().filter(|r| r.end <= s).map(|r| r.end - r.start).sum();
            *sel = Selection::range(s - before, e - before);
        } else if hits_construct {
            // selection intersects a link/image construct without being exactly
            // its text: if it is a LINK, retarget the whole link's destination
            // to the new URL (web-editor behavior for Ctrl+K on part of a
            // link). Images and mixed selections stay a no-op.
            if let Some(m) = block.markers.iter().find(|m| {
                m.kind == MarkerKind::Link && m.construct.start < e && m.construct.end > s
            }) {
                let c = m.construct.clone();
                let ms: Vec<ByteRange> = block
                    .markers
                    .iter()
                    .filter(|mm| mm.construct == c && mm.kind == MarkerKind::Link)
                    .map(|mm| mm.range.clone())
                    .collect();
                // the destination marker is the one starting with "]("
                if let Some(dm) = ms.iter().find(|r| ctx.src[r.start..].starts_with("](")) {
                    let tail = format!("]({})", url);
                    doc.delete(dm.clone());
                    doc.insert(dm.start, &tail);
                    let delta = tail.len() as isize - (dm.end - dm.start) as isize;
                    let map = |o: usize| {
                        if o >= dm.end { (o as isize + delta).max(0) as usize } else { o }
                    };
                    sel.anchor = map(sel.anchor);
                    sel.head = map(sel.head);
                }
            }
            ctx.refresh(doc);
            return;
        } else {
            let tail = format!("]({})", url);
            doc.insert(e, &tail);
            doc.insert(s, "[");
            *sel = Selection::range(s + 1, e + 1);
        }
    } else {
        let (_, block) = ctx.block_at(s);
        if let Some(m) = find_construct(&block.markers, MarkerKind::Link, s) {
            // caret inside an existing link: edit its destination instead of
            // nesting a new construct into the text
            let c = m.construct.clone();
            let ms: Vec<ByteRange> = block
                .markers
                .iter()
                .filter(|mm| mm.construct == c && mm.kind == MarkerKind::Link)
                .map(|mm| mm.range.clone())
                .collect();
            if let Some(dm) = ms.iter().find(|r| ctx.src[r.start..].starts_with("](")) {
                let tail = format!("]({})", url);
                doc.delete(dm.clone());
                doc.insert(dm.start, &tail);
                let delta = tail.len() as isize - (dm.end - dm.start) as isize;
                sel.head = ((sel.head as isize + delta).max(0) as usize).min(doc.text.len());
                sel.anchor = sel.head;
            }
            ctx.refresh(doc);
            return;
        }
        // collapsed caret not in a link: web editors use the word under the
        // caret as the link text (Ctrl+K inside a word)
        let mut tmp = Selection::caret(s);
        select_word(doc, &mut tmp, ctx);
        let (ws, we) = (tmp.start(), tmp.end());
        if ws < we {
            let snippet = format!("[{}]({})", &ctx.src[ws..we], url);
            doc.replace(ws..we, &snippet);
            *sel = Selection::range(ws + 1, we + 1);
        } else {
            let snippet = format!("[]({})", url);
            doc.insert(s, &snippet);
            *sel = Selection::caret(s + 1);
        }
    }
    ctx.refresh(doc);
}

/// Toggle an image: wrap the selection as `![sel](img.png)`; if the selection
/// is exactly an image's alt text, unwrap it back to plain text; with a caret
/// inside an image, select its alt text; otherwise insert an empty image.
pub fn toggle_image(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let (s, e) = (sel.start(), sel.end());
    let alt_of = |block: &Block, m: &MarkerRange| -> (usize, usize) {
        let inner: Vec<&MarkerRange> = block
            .markers
            .iter()
            .filter(|mm| mm.construct == m.construct && mm.kind == MarkerKind::Image)
            .collect();
        let text_start = inner.iter().map(|mm| mm.range.end).min().unwrap_or(m.construct.start);
        let text_end = inner.iter().map(|mm| mm.range.start).max().unwrap_or(m.construct.end);
        (text_start, text_end)
    };
    if s != e {
        let (_, block) = ctx.block_at(s);
        if let Some(m) = block
            .markers
            .iter()
            .find(|m| m.kind == MarkerKind::Image && m.construct.start <= s && m.construct.end >= e)
        {
            let (ts, te) = alt_of(block, m);
            if ts == s && te == e {
                let alt = ctx.src[s..e].to_string();
                let c = m.construct.clone();
                doc.delete(c.clone());
                doc.insert(c.start, &alt);
                sel.collapse(c.start + alt.len());
                ctx.refresh(doc);
                return;
            }
        }
        // selection partially overlapping any link/image construct: refuse
        // (wrapping would corrupt the existing construct's source)
        let hits_construct = block.markers.iter().any(|m| {
            (m.kind == MarkerKind::Link || m.kind == MarkerKind::Image)
                && m.construct.start < e
                && m.construct.end > s
        });
        if hits_construct {
            ctx.refresh(doc);
            return;
        }
        let text = ctx.src[s..e].to_string();
        doc.delete(s..e);
        // empty URL: the caret lands on the alt text, which opens the
        // image popup so the user can type the real source
        doc.insert(s, &format!("![{text}]()"));
        *sel = Selection::range(s + 2, s + 2 + text.len());
    } else {
        let (_, block) = ctx.block_at(s);
        if let Some(m) = block
            .markers
            .iter()
            .find(|m| m.kind == MarkerKind::Image && m.construct.start <= s && s <= m.construct.end)
        {
            let (ts, te) = alt_of(block, m);
            *sel = Selection::range(ts, te);
        } else {
            doc.insert(s, "![]()");
            // caret inside the empty URL parens: the link/image popup opens
            // focused on the URL so the user can type/paste the source
            *sel = Selection::caret(s + 4);
        }
    }
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Line prefix toggles (heading / list / quote / indent) — apply to every
// line the selection touches
// ---------------------------------------------------------------------------

/// Shift an offset through a list of (at, deleted_len, inserted_len) edits
/// applied at increasing positions within one line.
// Caret position after deleting `range`: full shift if the caret was past it,
// clamped to the range start if it was inside it.
fn caret_after_delete(caret: usize, range: &std::ops::Range<usize>) -> usize {
    if caret >= range.end {
        caret - (range.end - range.start)
    } else if caret > range.start {
        range.start
    } else {
        caret
    }
}

/// Map a point through a list of (at, del, ins) edits given in ORIGINAL
/// coordinates (any order, non-overlapping): deletions/insertions fully before
/// the point shift it; a point inside an edit maps to the edit's new start.
fn map_point(o: usize, edits: &[(usize, usize, usize)]) -> usize {
    let mut shift = 0i64;
    for &(at, del, ins) in edits {
        if at + del <= o {
            shift += ins as i64 - del as i64;
        } else if at < o {
            return at + ins;
        }
    }
    (o as i64 + shift).max(0) as usize
}

fn shift_offset(o: usize, edits: &[(usize, usize, usize)]) -> usize {
    let mut o = o;
    for &(at, del, ins) in edits {
        if o >= at + del {
            o = o + ins - del;
        } else if o > at {
            o = at + ins;
        }
    }
    o
}

fn selected_lines(ctx: &OpCtx, sel: &Selection) -> Vec<ByteRange> {
    let mut out = Vec::new();
    let s = sel.start();
    let e = sel.end().max(s + 1);
    let len = ctx.src.len();
    for b in &ctx.parsed.blocks {
        for l in &b.lines {
            // line range includes the trailing newline; intersect with selection.
            // A caret sitting exactly at a line end belongs to the NEXT line —
            // except at the very end of the document, where it belongs to the
            // last line (otherwise block ops do nothing on the final line).
            let caret_on_line = l.end > s || (s == l.end && l.end == len);
            if l.start < e && caret_on_line {
                out.push(l.clone());
            }
        }
    }
    out.sort_by_key(|l| l.start);
    out.dedup_by(|a, b| a.start == b.start);
    out
}

/// True for a fully blank line (no prefix markers, no content) — toolbar
/// block ops (heading/list/quote) skip these, like web editors: applying a
/// list to a selection must not turn blank separator lines into empty items.
fn line_is_blank(src: &str, line: &ByteRange) -> bool {
    let le = line_end_no_nl(src, line);
    let prefix = scan_line_prefix(src, line.start, le);
    prefix.tokens.is_empty() && src[line.start..le].trim().is_empty()
}

/// True for blocks whose lines are structural (converting their prefix would
/// corrupt the block): code fences, tables, raw HTML blocks.
fn structural_block(kind: &BlockKind) -> bool {
    matches!(kind, BlockKind::CodeBlock { .. } | BlockKind::Table { .. } | BlockKind::Html)
}

/// Set the heading level of all selected lines (0 = remove heading).
/// Cycle the heading level of the selected lines: paragraph -> H1 -> H2 ->
/// ... -> H6 -> paragraph. (GUI button for changing the header level.)
pub fn cycle_heading(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let lines = selected_lines(ctx, sel);
    let Some(line) = lines.first() else { return };
    let le = line_end_no_nl(&ctx.src, line);
    let prefix = scan_line_prefix(&ctx.src, line.start, le);
    let cur = prefix.heading().map(|(_, lv)| lv).unwrap_or(0);
    let next = if cur == 0 { 1 } else if cur >= 6 { 0 } else { cur + 1 };
    set_heading(doc, sel, next, ctx);
}

pub fn set_heading(doc: &mut Doc, sel: &mut Selection, level: u8, ctx: &mut OpCtx) {
    let level = level.min(6); // clamp instead of assert: public-API safety
    let lines = selected_lines(ctx, sel);
    // process last-to-first so earlier offsets stay valid
    for line in lines.iter().rev() {
        // blank separator lines are only skipped in multi-line selections;
        // a caret (or single-line selection) on an empty line formats that
        // block, like web editors do
        if (line_is_blank(&ctx.src, line) && lines.len() > 1)
            || structural_block(&ctx.block_at(line.start).1.kind)
        {
            continue;
        }
        let le = line_end_no_nl(&ctx.src, line);
        let prefix = scan_line_prefix(&ctx.src, line.start, le);
        let mut edits: Vec<(usize, usize, usize)> = Vec::new();
        // remove existing heading token
        if let Some((hr, _)) = prefix.heading() {
            edits.push((hr.start, hr.end - hr.start, 0));
        }
        // block-type conversion: a list item becoming a heading loses its
        // bullet/number marker (web editors convert the block, not nest)
        if let Some((mr, _, task)) = prefix.list_marker() {
            let mut r = mr.clone();
            if let Some(t) = task {
                r.end = r.end.max(t.end);
            }
            edits.push((r.start, r.end - r.start, 0));
        }
        // insertion point: after the last quote token, else after indent, else line start
        let insert_at = prefix
            .quotes()
            .last()
            .map(|q| q.end)
            .or_else(|| prefix.tokens.iter().find_map(|t| match t {
                PrefixToken::Indent(r) => Some(r.end),
                _ => None,
            }))
            .unwrap_or(line.start);
        let new_marker = if level > 0 {
            format!("{} ", "#".repeat(level as usize))
        } else {
            String::new()
        };
        if !new_marker.is_empty() {
            edits.push((insert_at, 0, new_marker.len()));
        }
        // sort by position; at equal positions, inserts come first in the array
        // so that right-to-left application performs the deletion first
        edits.sort_by_key(|e| (e.0, if e.1 > 0 { 1 } else { 0 }));
        // apply to doc last-to-first within the line
        for &(at, del, ins) in edits.iter().rev() {
            if del > 0 {
                doc.delete(at..at + del);
            }
            if ins > 0 {
                doc.insert(at, &new_marker);
            }
        }
        // shift selection
        sel.anchor = shift_offset(sel.anchor, &edits);
        sel.head = shift_offset(sel.head, &edits);
    }
    ctx.refresh(doc);
}

/// Toggle a list kind on all selected lines (same kind → remove the marker).
pub fn toggle_list(doc: &mut Doc, sel: &mut Selection, target: ListKind, ctx: &mut OpCtx) {
    let lines = selected_lines(ctx, sel);
    let mut touched_block: Option<usize> = None;
    for line in lines.iter().rev() {
        // blank separator lines are only skipped in multi-line selections;
        // a caret (or single-line selection) on an empty line formats that
        // block, like web editors do
        if (line_is_blank(&ctx.src, line) && lines.len() > 1)
            || structural_block(&ctx.block_at(line.start).1.kind)
        {
            continue;
        }
        let le = line_end_no_nl(&ctx.src, line);
        let mut prefix = scan_line_prefix(&ctx.src, line.start, le);
        // block-type conversion: a heading becoming a list item loses its `#`
        if let Some((hr, _)) = prefix.heading() {
            doc.delete(hr.clone());
            sel.anchor = shift_offset(sel.anchor, &[(hr.start, hr.end - hr.start, 0)]);
            sel.head = shift_offset(sel.head, &[(hr.start, hr.end - hr.start, 0)]);
            // re-scan against the NEW source with the line range shifted by
            // the deleted marker (do NOT ctx.refresh — `line` would go stale)
            let new_src = doc.text.text();
            let new_src: &str = &new_src;
            let line = line.start..line.end - (hr.end - hr.start);
            let le2 = line_end_no_nl(new_src, &line);
            prefix = scan_line_prefix(new_src, line.start, le2);
        }
        let mut edits: Vec<(usize, usize, usize)> = Vec::new();
        let insert_at = prefix
            .quotes()
            .last()
            .map(|q| q.end)
            .or_else(|| prefix.tokens.iter().find_map(|t| match t {
                PrefixToken::Indent(r) => Some(r.end),
                _ => None,
            }))
            .unwrap_or(line.start);
        if let Some((mrange, kind, task)) = prefix.list_marker() {
            let mut r = mrange.clone();
            if let Some(t) = task {
                // keep any trailing space the marker range already absorbed
                r.end = r.end.max(t.end);
            }
            let same = match (&kind, &target) {
                (ListKind::Bullet, ListKind::Bullet) => true,
                (ListKind::Ordered { .. }, ListKind::Ordered { .. }) => true,
                (ListKind::Task { .. }, ListKind::Task { .. }) => true,
                _ => false,
            };
            if same {
                // toggle off
                edits.push((r.start, r.end - r.start, 0));
            } else {
                let new_text = match &target {
                    ListKind::Bullet => "- ".to_string(),
                    ListKind::Ordered { delimiter, .. } => format!("1{} ", delimiter),
                    ListKind::Task { .. } => "- [ ] ".to_string(),
                };
                edits.push((r.start, r.end - r.start, new_text.len()));
                // stash the replacement text for application
                for e in edits.iter_mut() {
                    if e.2 > 0 && e.0 == r.start {
                        e.2 = new_text.len();
                    }
                }
                // apply replacement directly (handled below via REPL map)
                doc.replace(r.clone(), &new_text);
                sel.anchor = shift_offset(sel.anchor, &[(r.start, r.end - r.start, new_text.len())]);
                sel.head = shift_offset(sel.head, &[(r.start, r.end - r.start, new_text.len())]);
                ctx.refresh(doc);
                if let Some(bi) = ctx.parsed.block_at(line.start) {
                    touched_block = Some(bi);
                }
                continue;
            }
        } else {
            let new_text = match &target {
                ListKind::Bullet => "- ".to_string(),
                ListKind::Ordered { delimiter, .. } => format!("1{} ", delimiter),
                ListKind::Task { .. } => "- [ ] ".to_string(),
            };
            edits.push((insert_at, 0, new_text.len()));
            doc.insert(insert_at, &new_text);
            sel.anchor = shift_offset(sel.anchor, &[(insert_at, 0, new_text.len())]);
            sel.head = shift_offset(sel.head, &[(insert_at, 0, new_text.len())]);
            ctx.refresh(doc);
            if let Some(bi) = ctx.parsed.block_at(line.start) {
                touched_block = Some(bi);
            }
            continue;
        }
        // removal path
        edits.sort_by_key(|e| e.0);
        for &(at, del, ins) in edits.iter().rev() {
            if del > 0 {
                doc.delete(at..at + del);
            }
            let _ = ins;
        }
        sel.anchor = shift_offset(sel.anchor, &edits);
        sel.head = shift_offset(sel.head, &edits);
    }
    if let Some(bi) = touched_block {
        renumber_list(doc, sel, ctx, bi);
    }
    ctx.refresh(doc);
}

/// Toggle one level of blockquote on all selected lines.
pub fn toggle_quote(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let lines = selected_lines(ctx, sel);
    for line in lines.iter().rev() {
        // blank separator lines are only skipped in multi-line selections;
        // a caret (or single-line selection) on an empty line formats that
        // block, like web editors do
        if (line_is_blank(&ctx.src, line) && lines.len() > 1)
            || structural_block(&ctx.block_at(line.start).1.kind)
        {
            continue;
        }
        let le = line_end_no_nl(&ctx.src, line);
        let prefix = scan_line_prefix(&ctx.src, line.start, le);
        let first_quote = prefix.quotes().next().cloned();
        if let Some(qr) = first_quote {
            doc.delete(qr.clone());
            sel.anchor = shift_offset(sel.anchor, &[(qr.start, qr.end - qr.start, 0)]);
            sel.head = shift_offset(sel.head, &[(qr.start, qr.end - qr.start, 0)]);
        } else {
            doc.insert(line.start, "> ");
            sel.anchor = shift_offset(sel.anchor, &[(line.start, 0, 2)]);
            sel.head = shift_offset(sel.head, &[(line.start, 0, 2)]);
        }
    }
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Line editing (VS Code / web-editor parity): move / duplicate / delete the
// selected source line(s). In tables these delegate to row ops.
// ---------------------------------------------------------------------------

/// Move the selected line(s) one line up/down by swapping the source segment
/// with the adjacent line's segment (length-preserving, so offsets outside the
/// two segments are untouched).
pub fn move_lines(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, up: bool) {
    let lines = selected_lines(ctx, sel);
    if lines.is_empty() {
        return;
    }
    // in a table, only swap rows of the same table (never the delimiter line)
    let bi = ctx.block_at(sel.head).0;
    if matches!(ctx.parsed.blocks[bi].kind, BlockKind::Table { .. }) {
        let block = &ctx.parsed.blocks[bi];
        let li = block.line_index_at(sel.head);
        let swap_li = if up { li.checked_sub(1) } else { Some(li + 1) };
        let Some(swap_li) = swap_li else { return };
        if swap_li >= block.lines.len() {
            return;
        }
        let a = block.lines[li].clone();
        let b = block.lines[swap_li].clone();
        // never move the delimiter row
        let delim = if let BlockKind::Table { delimiter, .. } = &block.kind { delimiter.start } else { usize::MAX };
        if a.start == delim || b.start == delim {
            return;
        }
        let (first, second) = if up { (b, a) } else { (a, b) };
        let t1 = ctx.src[first.clone()].to_string();
        let t2 = ctx.src[second.clone()].to_string();
        // swap the two line segments (both include their trailing \n)
        doc.replace(second.start..second.end, &t1);
        doc.replace(first.start..first.end, &t2);
        // length-preserving: selection offsets are unchanged
        ctx.refresh(doc);
        return;
    }
    let src = ctx.src.clone();
    let span_start = lines.first().unwrap().start;
    let span_end = lines.last().unwrap().end.min(src.len());
    let span_len = span_end - span_start;
    if span_len == 0 {
        return;
    }
    // code fences are structural: never move the opening/closing fence line,
    // and never move a code line across the block boundary
    {
        let (_, cb) = ctx.block_at(span_start);
        if matches!(cb.kind, BlockKind::CodeBlock { .. }) {
            let first = cb.lines.first().map(|l| l.start);
            let last = cb.lines.last().map(|l| l.start);
            let is_fence = |ls: usize| Some(ls) == first || Some(ls) == last;
            if lines.iter().any(|l| is_fence(l.start)) {
                return;
            }
            // the neighbor line must be inside the same block and not a fence
            let neighbor_start = if up {
                if span_start == 0 { return; }
                src[..span_start - 1].rfind('\n').map(|i| i + 1).unwrap_or(0)
            } else {
                if span_end >= src.len() { return; }
                span_end
            };
            if neighbor_start < cb.range.start || neighbor_start >= cb.range.end || is_fence(neighbor_start) {
                return;
            }
        }
    }
    let (seg_start, seg_end, span_new_start) = if up {
        if span_start == 0 {
            return;
        }
        let prev_start = src[..span_start - 1].rfind('\n').map(|i| i + 1).unwrap_or(0);
        (prev_start, span_end, prev_start)
    } else {
        if span_end >= src.len() {
            return;
        }
        let next_end = src[span_end..].find('\n').map(|i| span_end + i + 1).unwrap_or(src.len());
        if next_end == span_end {
            return;
        }
        (span_start, next_end, span_start + (next_end - span_end))
    };
    let span_text = src[span_start..span_end].to_string();
    let neighbor_text = if up {
        src[seg_start..span_start].to_string()
    } else {
        src[span_end..seg_end].to_string()
    };
    let combined = if up {
        format!("{span_text}{neighbor_text}")
    } else {
        format!("{neighbor_text}{span_text}")
    };
    doc.replace(seg_start..seg_end, &combined);
    // map selection into the moved span (offsets outside are unchanged:
    // the swap is length-preserving)
    let map = |o: usize| -> usize {
        if o >= span_start && o <= span_end {
            (span_new_start + (o - span_start)).min(seg_start + combined.len())
        } else if up && o >= seg_start && o < span_start {
            seg_start + span_len + (o - seg_start)
        } else if !up && o >= span_end && o < seg_end {
            seg_start + (o - span_end)
        } else {
            o
        }
    };
    sel.anchor = map(sel.anchor);
    sel.head = map(sel.head);
    ctx.refresh(doc);
}

/// Duplicate the selected line(s) below themselves (Ctrl+Shift+D).
pub fn duplicate_line(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let lines = selected_lines(ctx, sel);
    if lines.is_empty() {
        return;
    }
    let src = ctx.src.clone();
    let span_start = lines.first().unwrap().start;
    let span_end = lines.last().unwrap().end.min(src.len());
    let span_text = src[span_start..span_end].to_string();
    // when the last line has no trailing newline, the copy needs a newline
    // BEFORE it (inserted at span_end), otherwise the two lines merge
    let text = if span_text.ends_with('\n') {
        span_text
    } else {
        format!("\n{span_text}")
    };
    doc.insert(span_end, &text);
    sel.anchor = shift_offset(sel.anchor, &[(span_end, 0, text.len())]);
    sel.head = shift_offset(sel.head, &[(span_end, 0, text.len())]);
    ctx.refresh(doc);
}

/// Delete the selected line(s) entirely, newline included (Ctrl+Shift+K).
/// In a table this removes the caret's row instead.
pub fn delete_line(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let bi = ctx.block_at(sel.head).0;
    if matches!(ctx.parsed.blocks[bi].kind, BlockKind::Table { .. }) {
        // in a table, "delete line" removes the caret's row
        table_remove_row(doc, sel, ctx, bi);
        return;
    }
    let lines = selected_lines(ctx, sel);
    if lines.is_empty() {
        return;
    }
    let src = ctx.src.clone();
    let span_start = lines.first().unwrap().start;
    let span_end = lines.last().unwrap().end.min(src.len());
    // never delete a code fence line (it would corrupt the block)
    {
        let (_, cb) = ctx.block_at(span_start);
        if matches!(cb.kind, BlockKind::CodeBlock { .. }) {
            let first = cb.lines.first().map(|l| l.start);
            let last = cb.lines.last().map(|l| l.start);
            if lines.iter().any(|l| Some(l.start) == first || Some(l.start) == last) {
                return;
            }
        }
    }
    // when deleting the last line (no trailing newline), also remove the
    // newline immediately before it so no empty line is left behind
    let (del_start, del_end) = if span_end >= src.len() && span_start > 0 && src.as_bytes()[span_start - 1] == b'\n' {
        (span_start - 1, span_end)
    } else {
        (span_start, span_end)
    };
    doc.delete(del_start..del_end);
    let caret = del_start.min(doc.text.text().len());
    sel.anchor = caret;
    sel.head = caret;
    ctx.refresh(doc);
}

/// Tab: indent the selected lines by two spaces (Shift-Tab outdents).
pub fn indent_lines(doc: &mut Doc, sel: &mut Selection, outdent: bool, ctx: &mut OpCtx) {
    let lines = selected_lines(ctx, sel);
    for line in lines.iter().rev() {
        let le = line_end_no_nl(&ctx.src, line);
        let prefix = scan_line_prefix(&ctx.src, line.start, le);
        if outdent {
            if let Some(PrefixToken::Indent(r)) = prefix.tokens.first() {
                let r = r.clone();
                // one nesting level: ordered markers are 3+ wide ("1. " = 3,
                // "10. " = 4), so an indent that is a multiple of 3 outdents
                // by 3; otherwise remove 2 (bullet "- " width)
                let remove = if r.len() >= 3 && r.len() % 3 == 0 { 3 } else { r.len().min(2) };
                doc.delete(r.start..r.start + remove);
                sel.anchor = shift_offset(sel.anchor, &[(r.start, remove, 0)]);
                sel.head = shift_offset(sel.head, &[(r.start, remove, 0)]);
            } else if let Some((mrange, _, task)) = prefix.list_marker() {
                // zero-indent list item: Shift+Tab un-lists it (converts the
                // line to a paragraph), like web editors
                let mut r = mrange.clone();
                if let Some(t) = task {
                    r.end = r.end.max(t.end);
                }
                doc.delete(r.clone());
                sel.anchor = shift_offset(sel.anchor, &[(r.start, r.len(), 0)]);
                sel.head = shift_offset(sel.head, &[(r.start, r.len(), 0)]);
            } else if let Some(qr) = prefix.quotes().next().cloned() {
                // zero-indent quote line: Shift+Tab un-quotes one level
                doc.delete(qr.clone());
                sel.anchor = shift_offset(sel.anchor, &[(qr.start, qr.len(), 0)]);
                sel.head = shift_offset(sel.head, &[(qr.start, qr.len(), 0)]);
            }
        } else if let Some((mr, _, task)) = prefix.list_marker() {
            // Tab on a list item nests it one level: the added indent must be
            // at least the marker width ("1. " needs 3, "10. " needs 4,
            // "- [ ] " needs 6) or CommonMark keeps it a sibling and
            // renumbering breaks. The marker width is measured WITHOUT the
            // existing indent, so an already-indented item gains exactly one
            // level instead of re-adding its own indent.
            let mut width = mr.end - mr.start;
            if let Some(t) = task {
                width = width.max(t.end - mr.start);
            }
            let width = width.max(2);
            doc.insert(line.start, &" ".repeat(width));
            sel.anchor = shift_offset(sel.anchor, &[(line.start, 0, width)]);
            sel.head = shift_offset(sel.head, &[(line.start, 0, width)]);
        } else if let Some(qr) = prefix.quotes().next().cloned() {
            // Tab on a quote line nests one quote level: insert "> " before
            // the existing quote marker (not spaces, which would not nest)
            doc.insert(qr.start, "> ");
            sel.anchor = shift_offset(sel.anchor, &[(qr.start, 0, 2)]);
            sel.head = shift_offset(sel.head, &[(qr.start, 0, 2)]);
        } else {
            doc.insert(line.start, "  ");
            sel.anchor = shift_offset(sel.anchor, &[(line.start, 0, 2)]);
            sel.head = shift_offset(sel.head, &[(line.start, 0, 2)]);
        }
    }
    ctx.refresh(doc);
    // indenting/outdenting moves items between nesting levels: renumber the
    // list run containing the caret (nested levels restart at 1)
    let bi = ctx.block_at(sel.head).0;
    renumber_list(doc, sel, ctx, bi);
}

/// Renumber the contiguous run of ordered list items containing block `bi`.
/// Flip the task checkbox (`[ ]` <-> `[x]`) of the list-item line containing
/// the caret. Driven by clicking the rendered checkbox in the gutter.
pub fn toggle_task_check(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let caret = sel.head;
    let (_, block) = ctx.block_at(caret);
    if !matches!(block.kind, BlockKind::ListItem { .. }) {
        return;
    }
    let li = block.line_index_at(caret);
    let Some(line) = block.lines.get(li).cloned() else { return };
    let le = line_end_no_nl(&ctx.src, &line);
    let prefix = scan_line_prefix(&ctx.src, line.start, le);
    let Some((_, ListKind::Task { .. }, Some(task))) = prefix.list_marker() else { return };
    let cur = &ctx.src[task.clone()];
    let new = if cur.starts_with("[x]") || cur.starts_with("[X]") { "[ ]" } else { "[x]" };
    doc.replace(task.clone(), new);
    ctx.refresh(doc);
}

pub fn renumber_list(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    // find the run of consecutive ListItem blocks around bi
    if bi >= ctx.parsed.blocks.len() || !ctx.parsed.blocks[bi].kind.is_list_item() {
        return;
    }
    let nblocks = ctx.parsed.blocks.len();
    let mut start = bi;
    while start > 0 && ctx.parsed.blocks[start - 1].kind.is_list_item() {
        start -= 1;
    }
    let mut end = bi;
    while end + 1 < nblocks && ctx.parsed.blocks[end + 1].kind.is_list_item() {
        end += 1;
    }
    // Collect every marked line across the run's blocks (nested items are
    // lines inside their parent block), in source order. Each entry:
    // (marker range, ordered?, delimiter, indent width, written number).
    struct M {
        range: ByteRange,
        ordered: bool,
        delim: char,
        indent: usize,
        written: u32,
    }
    let mut items: Vec<M> = Vec::new();
    for i in start..=end {
        let b = &ctx.parsed.blocks[i];
        for l in &b.lines {
            let le = line_end_no_nl(&ctx.src, l);
            let prefix = scan_line_prefix(&ctx.src, l.start, le);
            let indent: usize = prefix
                .tokens
                .iter()
                .take_while(|t| matches!(t, PrefixToken::Indent(_)))
                .map(|t| t.range().len())
                .sum();
            if let Some((mrange, kind, _task)) = prefix.list_marker() {
                match kind {
                    ListKind::Ordered { delimiter, .. } => {
                        let written = ctx.src[mrange.clone()]
                            .trim_start()
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect::<String>()
                            .parse()
                            .unwrap_or(1);
                        items.push(M { range: mrange.clone(), ordered: true, delim: *delimiter, indent, written });
                    }
                    _ => items.push(M { range: mrange.clone(), ordered: false, delim: '.', indent, written: 0 }),
                }
            }
        }
    }
    if items.is_empty() {
        return;
    }
    // Indent-aware numbering: a stack of (indent, ordered, delim, next
    // number). A deeper indent starts a NEW list whose numbering restarts at
    // 1 (WYSIWYG behavior when indenting an item); the outermost level keeps
    // the start number written in the source (CommonMark). A change of
    // marker type (bullet <-> ordered, or '.' <-> ')') at the same indent
    // also starts a new list (CommonMark: different marker = different list),
    // so a bullet line between ordered items must not consume their numbers.
    let base = items[0].indent;
    let mut stack: Vec<(usize, bool, char, u32)> = Vec::new();
    let mut edits: Vec<(ByteRange, String)> = Vec::new();
    for m in &items {
        while stack
            .last()
            .map(|(ind, ord, d, _)| *ind > m.indent || (*ind == m.indent && (*ord != m.ordered || *d != m.delim)))
            .unwrap_or(false)
        {
            stack.pop();
        }
        let n = if stack.last().map(|(ind, _, _, _)| *ind == m.indent).unwrap_or(false) {
            let e = stack.last_mut().unwrap();
            let n = e.3;
            e.3 += 1;
            n
        } else {
            let start_n = if m.indent == base { m.written.max(1) } else { 1 };
            stack.push((m.indent, m.ordered, m.delim, start_n + 1));
            start_n
        };
        if m.ordered {
            let new_text = format!("{}{} ", n, m.delim);
            if ctx.src[m.range.clone()] != new_text {
                edits.push((m.range.clone(), new_text));
            }
        }
    }
    // apply edits in reverse source order so earlier offsets don't shift
    let mut edit_list: Vec<(usize, usize, usize)> = Vec::new();
    for (range, text) in edits.iter().rev() {
        doc.replace(range.clone(), text);
        edit_list.push((range.start, range.end - range.start, text.len()));
    }
    if !edit_list.is_empty() {
        sel.anchor = map_point(sel.anchor, &edit_list);
        sel.head = map_point(sel.head, &edit_list);
    }
    ctx.refresh(doc);
}

/// Insert a thematic break on its own line below the caret's block.
/// Raw source prefix of the caret's line covering only CONTAINER tokens
/// (`>` quotes, indentation, list markers as matching spaces), so block-level
/// inserts nest inside the same containers instead of breaking out of them.
fn container_prefix(ctx: &OpCtx, off: usize) -> String {
    let (_, block) = ctx.block_at(off);
    let pre = block.line_prefix_at(&ctx.src, off);
    let mut out = String::new();
    for t in &pre.tokens {
        match t {
            PrefixToken::Quote(r) | PrefixToken::Indent(r) => out.push_str(&ctx.src[r.clone()]),
            PrefixToken::ListMarker { range, .. } => {
                for _ in 0..range.len() {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out
}

/// Block-insert actions (rule / fence / table) are no-ops inside a code
/// block or a table: raw inserted lines would corrupt the block's structure.
fn block_insert_allowed(block: &Block) -> bool {
    !matches!(block.kind, BlockKind::CodeBlock { .. } | BlockKind::Table { .. })
}

pub fn insert_rule(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    let (_, block) = ctx.block_at(sel.head);
    if !block_insert_allowed(block) {
        return;
    }
    let prefix = container_prefix(ctx, sel.head);
    let mut at = block.range.end;
    // ensure we are on a fresh line
    let src = &ctx.src;
    if at > 0 && src.as_bytes().get(at - 1) != Some(&b'\n') {
        doc.insert(at, "\n");
        at += 1;
    }
    // a `---` directly after a text line is a SETEXT underline, not a rule:
    // insert a blank (container-prefixed) line first unless the previous
    // line is already blank
    let last_line = block.lines.last().cloned().unwrap_or(block.range.clone());
    let le = if last_line.end > last_line.start
        && matches!(src.as_bytes().get(last_line.end - 1), Some(b'\n') | Some(b'\r'))
    {
        last_line.end - 1
    } else {
        last_line.end
    };
    let lpre = block.line_prefix_at(src, last_line.start);
    let prev_blank = src.get(lpre.range.end..le).map(|c| c.trim().is_empty()).unwrap_or(true);
    if !prev_blank {
        doc.insert(at, &format!("{prefix}\n"));
        at += prefix.len() + 1;
    }
    doc.insert(at, &format!("{prefix}---\n"));
    sel.collapse(at + prefix.len() + 4);
    ctx.refresh(doc);
}

/// Wrap the caret's block in a fenced code block (or insert an empty one).
pub fn insert_code_fence(doc: &mut Doc, sel: &mut Selection, lang: &str, ctx: &mut OpCtx) {
    let (_, block) = ctx.block_at(sel.head);
    if !block_insert_allowed(block) {
        return;
    }
    // nest the fence lines inside the caret's containers (e.g. `> ``` `)
    let prefix = container_prefix(ctx, sel.head);
    let fence = format!("{prefix}```{}\n", lang);
    // closing fence goes on its own line after the block
    let ends_with_nl = block.range.end > block.range.start
        && ctx.src.as_bytes().get(block.range.end - 1) == Some(&b'\n');
    let close = if ends_with_nl {
        format!("{prefix}```\n")
    } else {
        format!("\n{prefix}```\n")
    };
    let bs = block.range.start;
    let be = block.range.end;
    doc.insert(be, &close);
    doc.insert(bs, &fence);
    sel.collapse(bs + fence.len());
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

fn replace_table(doc: &mut Doc, ctx: &mut OpCtx, bi: usize, grid: &TableGrid) {
    let block = ctx.parsed.blocks[bi].clone();
    let mut out = table::serialize_table(grid, &ctx.src);
    // block.range may include a trailing newline; serialize ends with one
    if !block.range.is_empty() && ctx.src.as_bytes().get(block.range.end.wrapping_sub(1)) != Some(&b'\n') {
        out.pop(); // remove trailing newline
    }
    doc.replace(block.range.clone(), &out);
    ctx.refresh(doc);
}

fn caret_to_cell(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize, r: usize, c: usize) {
    if let Some(block) = ctx.parsed.blocks.get(bi) {
        if let Some(grid) = table::parse_table(&ctx.src, block) {
            if let Some(row) = grid.rows.get(r) {
                if let Some(cell) = row.get(c) {
                    sel.collapse(cell.content.start.min(doc.text.len()));
                }
            }
        }
    }
}

/// Enter inside a table: move to the cell below (same column); on the last
/// row, append a new row. A pure caret move does not touch the source.
pub fn table_enter(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(grid) = table::parse_table(&ctx.src, &block) else { return };
    let off = sel.head;
    // caret on the delimiter row: treat as the header's first cell so the
    // appended body row is entered at its first column
    let (r, c) = if off >= grid.delimiter.start && off <= grid.delimiter.end {
        (0, 0)
    } else {
        table::cell_at(&grid, off).unwrap_or((0, 0))
    };
    if r + 1 < grid.nrows() {
        // just move — no source change (defensive .get(): a hand-built grid
        // could have an empty row, and len()-1 would underflow)
        let target = grid
            .rows
            .get(r + 1)
            .and_then(|row| row.get(c.min(row.len().saturating_sub(1))))
            .map(|cell| cell.content.start)
            .unwrap_or(sel.head);
        sel.collapse(target);
        return;
    }
    // last row + EMPTY current cell: Enter EXITS the table (Typora /
    // ProseMirror behavior) instead of appending yet another row
    let cell_empty = grid
        .rows
        .get(r)
        .and_then(|row| row.get(c))
        .map(|cell| ctx.src[cell.content.start..cell.content.end].trim().is_empty())
        .unwrap_or(false);
    if cell_empty {
        let bend = block.range.end;
        if bi + 1 < ctx.parsed.blocks.len()
            && matches!(ctx.parsed.blocks[bi + 1].kind, BlockKind::Blank)
        {
            // a blank line already follows the table: just move into it
            let nb = &ctx.parsed.blocks[bi + 1];
            let nl = nb.lines.first().cloned().unwrap_or(nb.range.clone());
            sel.collapse(nl.start);
        } else {
            doc.insert(bend, "
");
            sel.collapse(bend + 1);
        }
        ctx.refresh(doc);
        return;
    }
    // last row: append a new row and move into it
    let mut grid = grid;
    table::add_row(&mut grid, r);
    replace_table(doc, ctx, bi, &grid);
    caret_to_cell(doc, sel, ctx, bi, r + 1, c);
}

/// Tab / Shift-Tab inside a table: next / previous cell (wraps rows).
pub fn table_move_cell(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize, back: bool) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(grid) = table::parse_table(&ctx.src, &block) else { return };
    let off = sel.head;
    let (r, c) = table::cell_at(&grid, off).unwrap_or((0, 0));
    let (nrows, ncols) = (grid.nrows(), grid.ncols().max(1));
    let flat = r * ncols + c;
    if back && flat == 0 {
        // Shift+Tab in the first cell exits the table (web-editor behavior):
        // caret to the end of the previous block, or the table's start when
        // the table is the first block
        if bi > 0 {
            // Walk back over blank separator blocks: a blank block's end
            // equals the table's start, and landing exactly on that offset
            // would render the caret inside the first cell instead of the
            // preceding content block.
            let mut j = bi - 1;
            while j > 0 {
                let p = &ctx.parsed.blocks[j];
                if !ctx.src[p.range.start..p.range.end].trim().is_empty() {
                    break;
                }
                j -= 1;
            }
            let prev = &ctx.parsed.blocks[j];
            let target = prev.range.end.min(block.range.start.saturating_sub(1).max(prev.range.start));
            sel.collapse(target);
        } else {
            sel.collapse(block.range.start);
        }
        return;
    }
    if !back && flat + 1 >= nrows * ncols {
        // tab past the last cell: append a row and move into it
        let mut grid = grid;
        table::add_row(&mut grid, nrows.saturating_sub(1));
        replace_table(doc, ctx, bi, &grid);
        caret_to_cell(doc, sel, ctx, bi, nrows, c);
        return;
    }
    let nf = if back { flat.saturating_sub(1) } else { flat + 1 };
    let (tr, tc) = (nf / ncols, nf % ncols);
    // pure caret move — no source change
    if let Some(row) = grid.rows.get(tr) {
        if let Some(cell) = row.get(tc) {
            sel.collapse(cell.content.start);
        }
    }
}

pub fn table_add_row(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (r, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::add_row(&mut grid, r);
    replace_table(doc, ctx, bi, &grid);
    caret_to_cell(doc, sel, ctx, bi, (r + 1).min(grid.nrows() - 1), c);
}

pub fn table_remove_row(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (r, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::remove_row(&mut grid, r);
    replace_table(doc, ctx, bi, &grid);
    let nr = r.min(grid.nrows().saturating_sub(1));
    caret_to_cell(doc, sel, ctx, bi, nr, c);
}

/// Delete the whole table block (caret lands on the following block).
pub fn table_remove(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    if !matches!(block.kind, BlockKind::Table { .. }) {
        return;
    }
    let range = block.range.clone();
    // keep the trailing newline structure tidy: remove the block plus its
    // trailing newline if present
    let mut end = range.end;
    if ctx.src.as_bytes().get(end) == Some(&b'\n') {
        end += 1;
    }
    doc.delete(range.start..end);
    let len = doc.text.text().len();
    let caret = range.start.min(len);
    sel.collapse(caret);
    ctx.refresh(doc);
}

/// Set the alignment marker of the caret's column.
pub fn table_set_column_align(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize, align: crate::model::ColumnAlign) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (r, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::set_column_align(&mut grid, c, align);
    replace_table(doc, ctx, bi, &grid);
    caret_to_cell(doc, sel, ctx, bi, r, c);
}

/// Resize the caret's column to `chars` content characters (drag on a column
/// border; expressed as padding spaces in every cell of the column).
pub fn table_set_column_width(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize, chars: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (r, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::set_column_width(&mut grid, c, chars);
    replace_table(doc, ctx, bi, &grid);
    caret_to_cell(doc, sel, ctx, bi, r, c);
}

pub fn table_add_column(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (_, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::add_column(&mut grid, c);
    replace_table(doc, ctx, bi, &grid);
    caret_to_cell(doc, sel, ctx, bi, 0, (c + 1).min(grid.ncols() - 1));
}

pub fn table_remove_column(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, bi: usize) {
    let block = ctx.parsed.blocks[bi].clone();
    let Some(mut grid) = table::parse_table(&ctx.src, &block) else { return };
    let (_, c) = table::cell_at(&grid, sel.head).unwrap_or((0, 0));
    table::remove_column(&mut grid, c);
    replace_table(doc, ctx, bi, &grid);
    let nc = c.min(grid.ncols().saturating_sub(1));
    caret_to_cell(doc, sel, ctx, bi, 0, nc);
}

/// Insert a new table (rows x cols) at the caret's line.
pub fn insert_table(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx, rows: usize, cols: usize) {
    let grid = TableGrid {
        block_range: 0..0,
        alignments: vec![ColumnAlign::None; cols],
        rows: (0..=rows)
            .map(|_| {
                (0..cols)
                    .map(|_| table::Cell { range: 0..0, content: 0..0, text: String::new(), raw: String::new() })
                    .collect()
            })
            .collect(),
        delimiter: 0..0,
    };
    let (_, block) = ctx.block_at(sel.head);
    if !block_insert_allowed(block) {
        return;
    }
    // nest every row inside the caret's containers (e.g. `> | a | b |`)
    let prefix = container_prefix(ctx, sel.head);
    let raw = table::serialize_table(&grid, &ctx.src);
    let text: String = raw
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let mut at = block.range.end;
    if at > 0 && ctx.src.as_bytes().get(at - 1) != Some(&b'\n') {
        doc.insert(at, "\n");
        at += 1;
    }
    doc.insert(at, &text);
    sel.collapse(at + prefix.len() + 1); // first header cell
    ctx.refresh(doc);
}

/// True if the caret is inside a table block.
pub fn in_table(ctx: &OpCtx, off: usize) -> Option<usize> {
    let (bi, block) = ctx.block_at(off);
    if matches!(block.kind, BlockKind::Table { .. }) {
        Some(bi)
    } else {
        None
    }
}

/// Lines of the document as ranges (for tests / view).
pub fn all_lines(src: &str) -> Vec<ByteRange> {
    split_lines(src, 0..src.len())
}

/// Is the caret in the last cell of its table (Tab there appends a row)?
pub fn in_last_cell(ctx: &OpCtx, off: usize) -> bool {
    let Some(bi) = in_table(ctx, off) else { return false };
    let block = &ctx.parsed.blocks[bi];
    let Some(grid) = table::parse_table(&ctx.src, block) else { return false };
    if let Some((r, c)) = table::cell_at(&grid, off) {
        return r + 1 >= grid.rows.len() && c + 1 >= grid.rows[r].len();
    }
    false
}

// ---------------------------------------------------------------------------
// Link inspection / editing (popup UI support)
// ---------------------------------------------------------------------------

/// The link/image construct containing `off` (caret inside its text or
/// markers), as (kind, construct range, text range, url).
pub fn link_at(ctx: &OpCtx, off: usize) -> Option<(MarkerKind, ByteRange, ByteRange, String)> {
    let (_, block) = ctx.block_at(off);
    let m = block
        .markers
        .iter()
        .find(|m| {
            (m.kind == MarkerKind::Link || m.kind == MarkerKind::Image)
                && m.construct.start <= off
                && off <= m.construct.end
        })?;
    // resolved URL (pulldown resolves reference-style links); fall back to
    // parsing the inline `[t](u)` form
    let resolved = ctx.parsed.link_urls.get(&m.construct.start).cloned();
    // a bare-URL autolink's construct is the URL text itself (not `[t](u)`),
    // so its "text" range is the whole construct
    let text = crate::model::construct_text_range(&ctx.src, &m.construct)
        .unwrap_or_else(|| m.construct.clone());
    let url = match resolved {
        Some(u) => u,
        None => crate::model::construct_parts(&ctx.src, &m.construct)?.1,
    };
    Some((m.kind, m.construct.clone(), text, url))
}

/// Replace the URL of an existing link construct, keeping its text.
/// Reference-style constructs (`[t][label]`) are rewritten to the inline
/// form `[t](url)` so the new URL lives in the construct itself.
pub fn set_link_url(doc: &mut Doc, sel: &mut Selection, construct: &ByteRange, url: &str, ctx: &mut OpCtx) {
    if let Some((text, _old)) = crate::model::construct_parts(&ctx.src, construct) {
        // inline form: url occupies text.end+2 .. construct.end-1 (in parens)
        set_link_url_inline(doc, sel, construct, text, url, ctx);
        return;
    }
    // reference-style: rewrite the whole construct as `[text](url)`
    let Some(text) = crate::model::construct_text_range(&ctx.src, construct) else {
        return;
    };
    let head = ctx.src[construct.start..text.end + 1].to_string(); // "[text]" or "![text]" (incl. ])
    let new = format!("{head}({url})");
    let clen = construct.end - construct.start;
    doc.replace(construct.clone(), &new);
    let edits = [(construct.start, clen, new.len())];
    sel.anchor = shift_offset(sel.anchor, &edits);
    sel.head = shift_offset(sel.head, &edits);
    ctx.refresh(doc);
}

fn set_link_url_inline(doc: &mut Doc, sel: &mut Selection, construct: &ByteRange, text: ByteRange, url: &str, ctx: &mut OpCtx) {
    let url_start = text.end + 2;
    let mut url_end = construct.end;
    if ctx.src.as_bytes().get(url_end.wrapping_sub(1)) == Some(&b')') {
        url_end -= 1;
    }
    if url_start > url_end {
        return;
    }
    let old_len = url_end - url_start;
    doc.replace(url_start..url_end, url);
    let edits = [(url_start, old_len, url.len())];
    sel.anchor = shift_offset(sel.anchor, &edits);
    sel.head = shift_offset(sel.head, &edits);
    ctx.refresh(doc);
}

/// Remove a link/image construct, keeping its text (works for inline and
/// reference-style forms alike).
/// Set the alt text / link text of an inline construct (`![alt](url)` or
/// `[text](url)`), escaping `]` so the construct keeps parsing.
pub fn set_construct_alt(doc: &mut Doc, sel: &mut Selection, construct: &ByteRange, alt: &str, ctx: &mut OpCtx) {
    let Some((text, _url)) = crate::model::construct_parts(&ctx.src, construct) else {
        return;
    };
    let new = alt.replace(']', "\\]");
    let old_len = text.end - text.start;
    doc.replace(text.clone(), &new);
    let edits = [(text.start, old_len, new.len())];
    sel.anchor = shift_offset(sel.anchor, &edits);
    sel.head = shift_offset(sel.head, &edits);
    ctx.refresh(doc);
}

pub fn remove_link(doc: &mut Doc, sel: &mut Selection, construct: &ByteRange, ctx: &mut OpCtx) {
    // an image construct (`![alt](url)`) is removed WHOLE (web-editor
    // behavior); a link unwraps to its text
    if ctx.src.as_bytes().get(construct.start) == Some(&b'!') {
        let clen = construct.end - construct.start;
        doc.delete(construct.clone());
        let edits = [(construct.start, clen, 0)];
        sel.anchor = shift_offset(sel.anchor, &edits);
        sel.head = shift_offset(sel.head, &edits);
        ctx.refresh(doc);
        return;
    }
    let Some(text) = crate::model::construct_text_range(&ctx.src, construct) else {
        return;
    };
    let text_str = ctx.src[text.clone()].to_string();
    let clen = construct.end - construct.start;
    doc.replace(construct.clone(), &text_str);
    let edits = [(construct.start, clen, text_str.len())];
    sel.anchor = shift_offset(sel.anchor, &edits);
    sel.head = shift_offset(sel.head, &edits);
    ctx.refresh(doc);
}

/// Shift+Enter: insert a hard line break (two trailing spaces + newline),
/// which renders as an actual line break within the same block. No-op in
/// tables (a row is a single line).
pub fn insert_hard_break(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    delete_selection(doc, sel, ctx);
    let caret = sel.head;
    let (_, block) = ctx.block_at(caret);
    if matches!(block.kind, BlockKind::Table { .. }) {
        return;
    }
    doc.insert(caret, "  \n");
    sel.collapse(caret + 3);
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Typing conveniences: auto-pairing and URL autolinking
// ---------------------------------------------------------------------------

/// Bracket/quote pairs that auto-close when typed (backtick and the GFM
/// emphasis chars included — `*`/`_`/`~` pair as themselves).
pub const PAIRS: [(char, char); 9] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
    ('*', '*'),
    ('_', '_'),
    ('~', '~'),
];

fn closer_of(open: char) -> Option<char> {
    PAIRS.iter().find(|(o, _)| *o == open).map(|(_, c)| *c)
}

/// Type a single character with auto-pairing: an opener typed before
/// whitespace/EOL/a closer (and outside code) inserts the closing char too,
/// with the caret between them. Returns true if a pair was inserted.
pub fn insert_char_paired(doc: &mut Doc, sel: &mut Selection, ch: char, ctx: &mut OpCtx) -> bool {
    if !sel.is_empty() {
        return false;
    }
    let caret = sel.head;
    let b0 = ctx.src.as_bytes();
    // typing a closer over the auto-inserted one just moves past it
    if PAIRS.iter().any(|(_, c)| *c == ch) && b0.get(caret) == Some(&(ch as u8)) {
        sel.collapse(caret + 1);
        ctx.refresh(doc);
        return true;
    }
    let Some(close) = closer_of(ch) else {
        return false;
    };
    // backticks never auto-pair next to another backtick: fence runs
    // (``` … ```) must be typeable literally, and the closer rule above
    // already handles typing over an auto-inserted closing backtick
    if ch == '`' && caret > 0 && b0.get(caret - 1) == Some(&b'`') {
        return false;
    }
    let (_, block) = ctx.block_at(caret);
    // no pairing inside code blocks or code spans
    if matches!(block.kind, BlockKind::CodeBlock { .. }) {
        return false;
    }
    if find_construct(&block.markers, MarkerKind::Code, caret).is_some() {
        return false;
    }
    let b = ctx.src.as_bytes();
    let next = b.get(caret).copied();
    // emphasis chars (`*`/`_`/`~`) pair conservatively: never mid-word
    let emphasis = matches!(ch, '*' | '_' | '~');
    let ok_next = match next {
        None => true,
        Some(nb) => {
            let nc = nb as char;
            // brackets pair before a word char too (Typora: `a(` -> `a()`),
            // quotes keep their conservative rule
            if matches!(ch, '(' | '[' | '{') && nc.is_ascii_alphanumeric() {
                true
            } else if emphasis {
                // pair only before whitespace/EOL/a closer (typing `*` over
                // its own closer is handled by the overtype rule above)
                nc.is_whitespace() || PAIRS.iter().any(|(_, c)| *c as u8 == nb)
            } else {
                nc.is_whitespace() || PAIRS.iter().any(|(_, c)| *c as u8 == nb) || nc == ch && ch == '"' || nc == ch && ch == '\''
            }
        }
    };
    // quotes only pair after whitespace/start/an opener (avoid "don't")
    let ok_prev = if ch == '"' || ch == '\'' {
        match caret {
            0 => true,
            _ => {
                let pb = b[caret - 1];
                pb.is_ascii_whitespace() || PAIRS.iter().any(|(o, _)| *o as u8 == pb)
            }
        }
    } else if emphasis {
        // pair after whitespace/start/another opener, but never right after
        // the same char (the 2nd `*` of `**` must overtype, not nest a pair)
        match caret {
            0 => true,
            _ => {
                let pb = b[caret - 1];
                pb.is_ascii_whitespace() || PAIRS.iter().any(|(o, _)| *o as u8 == pb && *o != ch)
            }
        }
    } else {
        true
    };
    if !(ok_next && ok_prev) {
        return false;
    }
    let mut s = String::new();
    s.push(ch);
    s.push(close);
    doc.insert(caret, &s);
    sel.collapse(caret + 1);
    ctx.refresh(doc);
    true
}

/// If the word just before `caret` is a bare URL (not already linked), wrap
/// it as `[url](url)`. Called after inserting a trailing space/newline.
pub fn maybe_autolink(doc: &mut Doc, sel: &mut Selection, ctx: &mut OpCtx) {
    // defensive: never index past the end of the source even if a caller
    // left the caret out of bounds
    let caret = ctx.src.len().min(sel.head);
    let caret = {
        let s = &ctx.src;
        let mut c = caret;
        while c > 0 && !s.is_char_boundary(c) {
            c -= 1;
        }
        c
    };
    if caret == 0 {
        return;
    }
    let (_, block) = ctx.block_at(caret);
    if matches!(block.kind, BlockKind::CodeBlock { .. } | BlockKind::Table { .. }) {
        return;
    }
    let b = ctx.src.as_bytes();
    // skip the trailing whitespace back to the word end, then scan the URL
    let is_url_char = |c: u8| c.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&c);
    let mut end = caret;
    while end > 0 && (b[end - 1] as char).is_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_url_char(b[start - 1]) {
        start -= 1;
    }
    let word = &ctx.src[start..end];
    let is_url = (word.starts_with("https://") || word.starts_with("http://"))
        && word.len() > 8
        || word.starts_with("www.") && word.len() > 4;
    // GFM email autolink: local@domain.tld
    let is_email = {
        let at = word.find('@');
        match at {
            Some(i) if i > 0 => {
                let dom = &word[i + 1..];
                match dom.rfind('.') {
                    Some(d) => dom[d + 1..].len() >= 2 && dom[d + 1..].bytes().all(|c| c.is_ascii_alphabetic()),
                    None => false,
                }
            }
            _ => false,
        }
    };
    if (!is_url && !is_email) || word.contains('[') || word.contains(']') || word.contains('(') {
        return;
    }
    // already inside a link or code span? (a bare-URL autolink marker has the
    // URL text as its construct, which is not `[t](u)` form — those don't
    // count, typing a URL + space still wraps it into a real link)
    if let Some(m) = find_construct(&block.markers, MarkerKind::Link, start) {
        if crate::model::construct_parts(&ctx.src, &m.construct).is_some() {
            return;
        }
    }
    if find_construct(&block.markers, MarkerKind::Code, start).is_some() {
        return;
    }
    let href = if word.contains('@') {
        format!("mailto:{word}")
    } else if word.starts_with("www.") {
        format!("https://{word}")
    } else {
        word.to_string()
    };
    let repl = format!("[{word}]({href})");
    let delta = repl.len() as i64 - (end - start) as i64;
    doc.replace(start..end, &repl);
    sel.collapse((caret as i64 + delta).max(0) as usize);
    ctx.refresh(doc);
}

// ---------------------------------------------------------------------------
// Find & replace
// ---------------------------------------------------------------------------

/// All source ranges matching `query` (case-insensitive), skipping matches
/// that lie entirely inside concealed (invisible) marker ranges.
pub fn find_ranges(ctx: &OpCtx, query: &str) -> Vec<ByteRange> {
    find_ranges_opts(ctx, query, false, false)
}

/// Find with options: `match_case` (default is case-insensitive), `whole_word`
/// (match boundaries must be non-word chars; word = alphanumeric or `_`).
pub fn find_ranges_opts(ctx: &OpCtx, query: &str, match_case: bool, whole_word: bool) -> Vec<ByteRange> {
    if query.is_empty() {
        return Vec::new();
    }
    let src = &ctx.src;
    let qchars: Vec<char> = query.chars().collect();
    let schars: Vec<(usize, char)> = src.char_indices().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let eq = |a: char, b: char| if match_case { a == b } else { a.to_lowercase().eq(b.to_lowercase()) };
    let mut out: Vec<ByteRange> = Vec::new();
    let mut i = 0;
    while i < schars.len() {
        let mut m = true;
        for (k, qc) in qchars.iter().enumerate() {
            match schars.get(i + k) {
                Some((_, c)) if eq(*c, *qc) => {}
                _ => {
                    m = false;
                    break;
                }
            }
        }
        if m && whole_word {
            // boundaries must not be word chars
            let before = if i > 0 { Some(schars[i - 1].1) } else { None };
            let after = schars.get(i + qchars.len()).map(|(_, c)| *c);
            if before.map_or(false, is_word) || after.map_or(false, is_word) {
                m = false;
            }
        }
        if m {
            let start = schars[i].0;
            let end = schars[i + qchars.len() - 1].0 + schars[i + qchars.len() - 1].1.len_utf8();
            out.push(start..end);
            i += qchars.len();
        } else {
            i += 1;
        }
    }
    // drop matches fully inside a concealed range
    out.retain(|r| {
        let (_, block) = ctx.block_at(r.start);
        !all_conceal_ranges(block, src).iter().any(|c| c.start <= r.start && r.end <= c.end)
    });
    out
}

/// Replace one source range with plain text (replace-one).
pub fn replace_range(doc: &mut Doc, sel: &mut Selection, range: &ByteRange, text: &str, ctx: &mut OpCtx) {
    doc.replace(range.clone(), text);
    let edits = [(range.start, range.end - range.start, text.len())];
    sel.anchor = map_point(sel.anchor, &edits);
    sel.head = map_point(sel.head, &edits);
    ctx.refresh(doc);
}

/// Replace every match of `query` with `text`. Returns the number replaced.
pub fn replace_all(doc: &mut Doc, sel: &mut Selection, query: &str, text: &str, ctx: &mut OpCtx) -> usize {
    let ranges = find_ranges(ctx, query);
    let n = ranges.len();
    let mut edits: Vec<(usize, usize, usize)> = Vec::new();
    for r in ranges.iter().rev() {
        doc.replace(r.clone(), text);
        edits.push((r.start, r.end - r.start, text.len()));
    }
    sel.anchor = map_point(sel.anchor, &edits);
    sel.head = map_point(sel.head, &edits);
    ctx.refresh(doc);
    n
}
