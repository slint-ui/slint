//! GFM table grid model + round-trip (docs/plan.md §3: "table grid
//! round-trip"). A table block's source is parsed into a grid of cells, each
//! cell keeping its exact source range; edits (add/remove row/column, cell
//! navigation, cell text edits) operate on the grid and are serialized back
//! to canonical GFM, preserving column alignments.

use crate::model::{Block, BlockKind, ByteRange, ColumnAlign};
use crate::parse::split_lines;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Range of the cell's raw source content (between the pipes, untrimmed).
    pub range: ByteRange,
    /// Range of the trimmed content (what the user edits).
    pub content: ByteRange,
    pub text: String,
    /// Raw untrimmed source text of the cell. Structural edits (add/remove
    /// row/column) re-serialize from this so the user's own spacing survives;
    /// empty for synthesized cells (new row/column).
    pub raw: String,
}

impl Cell {
    /// Text as rendered: escaped pipes `\|` display as literal `|` (the
    /// backslash itself is concealed by the block-level conceal ranges).
    pub fn display_text(&self) -> String {
        self.text.trim().replace("\\|", "|")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableGrid {
    /// Range of the whole table block.
    pub block_range: ByteRange,
    pub alignments: Vec<ColumnAlign>,
    /// Row 0 = header. Each row is a vec of cells.
    pub rows: Vec<Vec<Cell>>,
    /// The delimiter row range (`|---|:-:|...`).
    pub delimiter: ByteRange,
}

/// Split a table row line into cell ranges. Handles escaped pipes `\|`.
/// `line` is the full line range including trailing newline.
fn split_row_cells(src: &str, line: &ByteRange) -> Vec<ByteRange> {
    let b = src.as_bytes();
    let start = line.start;
    let mut end = line.end;
    // strip the trailing newline, CRLF included — a stray '\r' in the last
    // cell would break re-parsing of the serialized table
    while end > start && matches!(b[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    let mut cells = Vec::new();
    let mut i = start;
    // skip leading pipe
    if i < end && b[i] == b'|' {
        i += 1;
    }
    let mut cell_start = i;
    while i < end {
        if b[i] == b'\\' && i + 1 < end && b[i + 1] == b'|' {
            i += 2;
            continue;
        }
        if b[i] == b'|' {
            cells.push(cell_start..i);
            i += 1;
            cell_start = i;
            continue;
        }
        i += 1;
    }
    // trailing cell (after last pipe) if any content or if line didn't end with pipe
    if cell_start < end || (end > start && b[end - 1] != b'|') {
        cells.push(cell_start..end);
    }
    cells
}

fn make_cell(src: &str, range: ByteRange) -> Cell {
    let raw = &src[range.clone()];
    let trimmed = raw.trim_matches([' ', '\t', '\r']);
    // content range = the trimmed region within the raw cell range
    let lead = raw.len() - raw.trim_start_matches([' ', '\t', '\r']).len();
    let content = range.start + lead..range.start + lead + trimmed.len();
    Cell { range, content, text: trimmed.to_string(), raw: raw.to_string() }
}

/// Parse the table `block` into a grid. Returns None if not a table.
pub fn parse_table(src: &str, block: &Block) -> Option<TableGrid> {
    let (alignments, delimiter, header, rows) = match &block.kind {
        BlockKind::Table { alignments, delimiter, header, rows } => {
            (alignments.clone(), delimiter.clone(), header.clone(), rows.clone())
        }
        _ => return None,
    };
    let lines = split_lines(src, block.range.clone());
    let mut all_rows: Vec<ByteRange> = Vec::new();
    if !header.is_empty() {
        // header range covers the header line
        all_rows.push(header.clone());
    }
    all_rows.extend(rows.iter().cloned());
    // Fallback: use lines if pulldown ranges look off
    if all_rows.is_empty() {
        all_rows = lines.iter().skip(1).cloned().collect();
    }
    let mut grid_rows: Vec<Vec<Cell>> = Vec::new();
    for r in &all_rows {
        let cells = split_row_cells(src, r).into_iter().map(|cr| make_cell(src, cr)).collect();
        grid_rows.push(cells);
    }
    // GFM: cells beyond the delimiter's column count are dropped (a ragged
    // row must not render past the grid)
    let ncols_delim = split_row_cells(src, &delimiter).len();
    if ncols_delim > 0 {
        for row in grid_rows.iter_mut() {
            row.truncate(ncols_delim);
        }
    }
    // alignments from the delimiter line if pulldown gave none
    let alignments = if alignments.is_empty() {
        parse_delimiter_alignments(src, &delimiter)
    } else {
        alignments
    };
    Some(TableGrid {
        block_range: block.range.clone(),
        alignments,
        rows: grid_rows,
        delimiter,
    })
}

pub fn parse_delimiter_alignments(src: &str, delimiter: &ByteRange) -> Vec<ColumnAlign> {
    let mut out = Vec::new();
    for c in split_row_cells(src, delimiter) {
        let t = src[c].trim();
        let left = t.starts_with(':');
        let right = t.ends_with(':');
        out.push(match (left, right) {
            (true, true) => ColumnAlign::Center,
            (true, false) => ColumnAlign::Left,
            (false, true) => ColumnAlign::Right,
            (false, false) => ColumnAlign::None,
        });
    }
    out
}

/// Serialize a grid back to canonical GFM table source. The output ends with
/// a trailing newline after the last row (so it can replace a block range
/// that includes one); callers replacing a range without a trailing newline
/// pop it (see `ops::replace_table`). Columns are realigned with padding.
pub fn serialize_table(grid: &TableGrid, src: &str) -> String {
    let ncols = grid.rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut aligns = grid.alignments.clone();
    while aligns.len() < ncols {
        aligns.push(ColumnAlign::None);
    }
    // column widths from cell text length in CHARS (not bytes — CJK text is
    // 3 bytes per char and would misalign the padding)
    let mut widths = vec![3usize; ncols]; // at least room for "---"
    for row in &grid.rows {
        for (ci, cell) in row.iter().enumerate() {
            widths[ci] = widths[ci].max(cell.text.chars().count().max(3));
        }
    }
    let fmt_cell = |cell: &Cell, ci: usize| -> String {
        // preserve the cell's original raw text (user's spacing) on
        // structural edits; only synthesized cells get padded
        if !cell.raw.is_empty() {
            return cell.raw.clone();
        }
        let text = &cell.text;
        let w = widths[ci];
        let pad = w.saturating_sub(text.chars().count());
        match aligns.get(ci) {
            Some(ColumnAlign::Right) => format!("{}{} ", " ".repeat(pad), text),
            Some(ColumnAlign::Center) => {
                let l = pad / 2;
                format!("{}{}{} ", " ".repeat(l), text, " ".repeat(pad - l))
            }
            _ => format!("{} ", text) + &" ".repeat(pad),
        }
    };
    let mut out = String::new();
    // header
    if let Some(header) = grid.rows.first() {
        out.push('|');
        for ci in 0..ncols {
            let cell = header.get(ci);
            out.push_str(&format!("{}|", cell.map(|c| fmt_cell(c, ci)).unwrap_or_else(|| "   ".to_string())));
        }
        out.push('\n');
    }
    // delimiter: preserve the original raw line (spacing included) when the
    // column count and alignments are unchanged — structural edits must not
    // compact `| --- | --- |` into `|---|---|`; rebuild only when an align op
    // or a column add/remove actually changed the delimiter's shape
    let raw_delim_cols = split_row_cells(src, &grid.delimiter).len();
    let raw_aligns = parse_delimiter_alignments(src, &grid.delimiter);
    if !grid.delimiter.is_empty()
        && raw_delim_cols == ncols
        && raw_aligns == *aligns
        && grid.delimiter.end <= src.len()
    {
        let raw = src[grid.delimiter.clone()].trim_end_matches(['\n', '\r']);
        out.push_str(raw);
        out.push('\n');
    } else {
        // fixed standard cells per alignment (markdown does not require the
        // delimiter to match column widths)
        out.push('|');
        for ci in 0..ncols {
            let cell = match aligns.get(ci) {
                Some(ColumnAlign::Left) => ":--",
                Some(ColumnAlign::Right) => "--:",
                Some(ColumnAlign::Center) => ":-:",
                _ => "---",
            };
            out.push_str(&format!("{}|", cell));
        }
        out.push('\n');
    }
    // body rows
    for row in grid.rows.iter().skip(1) {
        out.push('|');
        for ci in 0..ncols {
            let cell = row.get(ci);
            out.push_str(&format!("{}|", cell.map(|c| fmt_cell(c, ci)).unwrap_or_else(|| "   ".to_string())));
        }
        out.push('\n');
    }
    out
}

/// Escape pipe characters in cell text so it round-trips.
pub fn escape_cell_text(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// Find the cell containing byte offset `off` in the grid.
/// Returns (row, col). Offsets on pipes/between cells fall back to the
/// nearest cell on the same row.
pub fn cell_at(grid: &TableGrid, off: usize) -> Option<(usize, usize)> {
    for (ri, row) in grid.rows.iter().enumerate() {
        for (ci, cell) in row.iter().enumerate() {
            if off >= cell.range.start && off <= cell.range.end {
                return Some((ri, ci));
            }
        }
    }
    // fallback: nearest cell on the row whose range contains or precedes off
    let mut best: Option<(usize, usize, usize)> = None; // (ri, ci, distance)
    for (ri, row) in grid.rows.iter().enumerate() {
        for (ci, cell) in row.iter().enumerate() {
            let d = if off < cell.range.start {
                cell.range.start - off
            } else {
                off - cell.range.end
            };
            if best.map(|(_, _, bd)| d < bd).unwrap_or(true) {
                best = Some((ri, ci, d));
            }
        }
    }
    best.map(|(ri, ci, _)| (ri, ci))
}

/// Replace the table block's source with `new_text` (must have same line
/// structure produced by serialize_table). Returns the range replaced.
pub fn table_block_range(grid: &TableGrid) -> ByteRange {
    grid.block_range.clone()
}

/// Compute the source range of a cell's content after re-serialization is NOT
/// stable, so cell navigation works on the grid and maps back via the rows.
impl TableGrid {
    pub fn ncols(&self) -> usize {
        self.rows.iter().map(|r| r.len()).max().unwrap_or(0)
    }
    pub fn nrows(&self) -> usize {
        self.rows.len()
    }
}

/// Insert a new empty row after row `ri`.
pub fn add_row(grid: &mut TableGrid, ri: usize) {
    let ncols = self_ncols(grid);
    let new_row: Vec<Cell> = (0..ncols)
        .map(|_ci| Cell {
            range: 0..0,
            content: 0..0,
            text: String::new(),
            raw: String::new(),
        })
        .collect();
    let at = (ri + 1).min(grid.rows.len());
    grid.rows.insert(at, new_row);
    let _ = ci_unused();
}

fn self_ncols(grid: &TableGrid) -> usize {
    grid.ncols()
}
fn ci_unused() {}

/// Remove row `ri` (never removes the header).
pub fn remove_row(grid: &mut TableGrid, ri: usize) {
    if ri > 0 && ri < grid.rows.len() {
        grid.rows.remove(ri);
    }
}

/// Insert a new empty column after column `ci`.
pub fn add_column(grid: &mut TableGrid, ci: usize) {
    // ragged tables: ncols() is the MAX row width, but shorter rows (and the
    // alignments vec, sized by the delimiter row) cannot take an insert at
    // that index — clamp per row / per vec to avoid a panic
    let at = ci + 1;
    for row in &mut grid.rows {
        row.insert(
            at.min(row.len()),
            Cell { range: 0..0, content: 0..0, text: String::new(), raw: String::new() },
        );
    }
    let mut aligns = grid.alignments.clone();
    aligns.insert(at.min(aligns.len()), ColumnAlign::None);
    grid.alignments = aligns;
}

/// Remove column `ci`.
pub fn remove_column(grid: &mut TableGrid, ci: usize) {
    for row in &mut grid.rows {
        if ci < row.len() {
            row.remove(ci);
        }
    }
    if ci < grid.alignments.len() {
        grid.alignments.remove(ci);
    }
}

/// Set a cell's text (used when editing inside a cell via generic text ops —
/// here only for table-level ops like clearing).
pub fn set_cell_text(grid: &mut TableGrid, ri: usize, ci: usize, text: &str) {
    if let Some(row) = grid.rows.get_mut(ri) {
        if let Some(cell) = row.get_mut(ci) {
            cell.text = escape_cell_text(text);
        }
    }
}

/// Set a column's alignment marker (`:--` / `:-:` / `--:` / `---`).
pub fn set_column_align(grid: &mut TableGrid, ci: usize, align: ColumnAlign) {
    while grid.alignments.len() <= ci {
        grid.alignments.push(ColumnAlign::None);
    }
    grid.alignments[ci] = align;
}

/// Resize a column to `chars` content characters by padding/trimming every
/// cell's raw text (markdown tables have no width syntax; padding spaces are
/// the canonical way to express it, and `raw` round-trips them).
pub fn set_column_width(grid: &mut TableGrid, ci: usize, chars: usize) {
    let chars = chars.max(3);
    for row in grid.rows.iter_mut() {
        if let Some(cell) = row.get_mut(ci) {
            let text = cell.text.trim();
            let pad = chars.saturating_sub(text.chars().count());
            // keep one leading space and pad on the right (like `| a   |`)
            cell.raw = format!(" {}{} ", text, " ".repeat(pad));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    fn grid_of(src: &str) -> TableGrid {
        let doc = parse(src);
        let bi = doc.blocks.iter().position(|b| matches!(b.kind, BlockKind::Table { .. })).unwrap();
        parse_table(src, &doc.blocks[bi]).unwrap()
    }

    #[test]
    fn round_trip() {
        let src = "| a | b |\n|---|:-:|\n| 1 | 2 |\n";
        let g = grid_of(src);
        assert_eq!(g.nrows(), 2);
        assert_eq!(g.ncols(), 2);
        assert_eq!(g.alignments, vec![ColumnAlign::None, ColumnAlign::Center]);
        let out = serialize_table(&g, src);
        let g2 = grid_of(&format!("{}\n", out));
        let texts = |gg: &TableGrid| gg.rows.iter().map(|r| r.iter().map(|c| c.text.clone()).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(texts(&g2), texts(&g), "round-trip must preserve cells: got {:?}", out);
        assert_eq!(g2.alignments, g.alignments);
    }

    #[test]
    fn escaped_pipes() {
        let src = "| a\\|b | c |\n|---|---|\n| x | y |\n";
        let g = grid_of(src);
        assert_eq!(g.rows[0][0].text, "a\\|b");
        let out = serialize_table(&g, src);
        let g2 = grid_of(&format!("{}\n", out));
        assert_eq!(g2.rows[0][0].text, "a\\|b");
        assert_eq!(g2.ncols(), 2);
    }

    #[test]
    fn add_remove_row_col() {
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let mut g = grid_of(src);
        add_row(&mut g, 1);
        assert_eq!(g.nrows(), 3);
        add_column(&mut g, 0);
        assert_eq!(g.ncols(), 3);
        remove_column(&mut g, 0);
        assert_eq!(g.ncols(), 2);
        remove_row(&mut g, 2);
        assert_eq!(g.nrows(), 2);
        let out = serialize_table(&g, src);
        let g2 = grid_of(&format!("{}\n", out));
        assert_eq!(g2.rows.len(), 2);
    }
}
