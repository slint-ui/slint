//! The parsed document model: blocks with source ranges, inline spans with
//! styles and marker ranges, and the per-line prefix scanner (quotes, list
//! markers, heading hashes, fences) that both conceal/reveal and the
//! structure-aware editing ops are built on.
//!
//! All ranges are **byte ranges into the source string**.

use std::ops::Range;

pub type ByteRange = Range<usize>;

/// What kind of list marker a line carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ListKind {
    Bullet,
    Ordered { start: u32, delimiter: char }, // delimiter is '.' or ')'
    Task { checked: bool },
}

impl ListKind {
    pub fn is_ordered(&self) -> bool {
        matches!(self, ListKind::Ordered { .. })
    }
    pub fn is_task(&self) -> bool {
        matches!(self, ListKind::Task { .. })
    }
}

/// One token in a line's prefix, e.g. `> `, `- `, `3. `, `## `, ` ``` `.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefixToken {
    /// Leading spaces/tabs (nesting indent). Range covers the whitespace.
    Indent(ByteRange),
    /// `>` plus optional following space.
    Quote(ByteRange),
    /// A list marker: `- `, `1. `, `- [ ] ` ...
    ListMarker { range: ByteRange, kind: ListKind, task_range: Option<ByteRange> },
    /// `#`..`######` plus following space.
    Heading { range: ByteRange, level: u8 },
    /// A fence opener/closer: ` ```lang ` or `~~~`.
    Fence { range: ByteRange, lang: String },
}

impl PrefixToken {
    pub fn range(&self) -> ByteRange {
        match self {
            PrefixToken::Indent(r) => r.clone(),
            PrefixToken::Quote(r) => r.clone(),
            PrefixToken::ListMarker { range, .. } => range.clone(),
            PrefixToken::Heading { range, .. } => range.clone(),
            PrefixToken::Fence { range, .. } => range.clone(),
        }
    }
}

/// The scanned prefix of a source line: the ordered tokens plus the range of
/// the whole prefix (everything before the content).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinePrefix {
    pub tokens: Vec<PrefixToken>,
    /// Byte range of the entire prefix (start of line .. content start).
    pub range: ByteRange,
}

impl LinePrefix {
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }
    /// Content start = end of prefix range.
    pub fn content_start(&self) -> usize {
        self.range.end
    }
    pub fn quotes(&self) -> impl Iterator<Item = &ByteRange> + '_ {
        self.tokens.iter().filter_map(|t| match t {
            PrefixToken::Quote(r) => Some(r),
            _ => None,
        })
    }
    pub fn list_marker(&self) -> Option<(&ByteRange, &ListKind, Option<&ByteRange>)> {
        self.tokens.iter().find_map(|t| match t {
            PrefixToken::ListMarker { range, kind, task_range } => {
                Some((range, kind, task_range.as_ref()))
            }
            _ => None,
        })
    }
    pub fn heading(&self) -> Option<(&ByteRange, u8)> {
        self.tokens.iter().find_map(|t| match t {
            PrefixToken::Heading { range, level } => Some((range, *level)),
            _ => None,
        })
    }
    pub fn indent_width(&self) -> usize {
        // rendered width of the indent (tab = 4)
        self.tokens.iter().map(|t| match t {
            PrefixToken::Indent(r) => r.len(), // approximation; tabs expanded by caller if needed
            _ => 0,
        }).sum()
    }
}

/// True for a line-break byte. pulldown-cmark treats `\n`, `\r\n` AND a lone
/// `\r` as line endings, so every line-boundary scan must too (byte offsets
/// stay exact — we never rewrite the source).
pub fn is_nl(b: u8) -> bool {
    b == b'\n' || b == b'\r'
}

/// Length of the newline unit starting at byte `i` (`\r\n` counts as one).
pub fn nl_unit_len(b: &[u8], i: usize) -> usize {
    if b.get(i) == Some(&b'\r') && b.get(i + 1) == Some(&b'\n') {
        2
    } else {
        1
    }
}

/// Scan the prefix of the source line `[line_start, line_end)`
/// (`line_end` may include the trailing `\n`; it is not consumed).
/// Heuristic matching CommonMark link reference definitions: up to 3 leading
/// spaces, `[label]` (non-empty, no `]` inside), `:`, then a destination.
/// pulldown-cmark consumes these lines silently, so the block model sees them
/// only as gaps — this scan lets us conceal them like other markers.
pub fn line_is_link_def(src: &str, start: usize, end_no_nl: usize) -> bool {
    let b = src.as_bytes();
    let mut i = start;
    let mut spaces = 0;
    while i < end_no_nl && b[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    if i >= end_no_nl || b[i] != b'[' {
        return false;
    }
    i += 1;
    let label_start = i;
    while i < end_no_nl && b[i] != b']' && !is_nl(b[i]) {
        i += 1;
    }
    if i >= end_no_nl || i == label_start {
        return false;
    }
    i += 1; // past ']'
    if i >= end_no_nl || b[i] != b':' {
        return false;
    }
    i += 1;
    while i < end_no_nl && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i < end_no_nl
}

/// True when the line `start..end_no_nl` is ONLY a link-def title: a quoted
/// string (`"..."`, `'...'`) or parenthesized (`(...)`), optionally indented.
/// CommonMark allows the title of `[label]: url "title"` to move to this line.
pub fn line_is_link_def_title(src: &str, start: usize, end_no_nl: usize) -> bool {
    let b = src.as_bytes();
    let mut i = start;
    let mut spaces = 0;
    while i < end_no_nl && b[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    if i >= end_no_nl {
        return false;
    }
    let open = b[i];
    let close = match open {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return false,
    };
    let mut j = end_no_nl;
    while j > i && (b[j - 1] == b' ' || b[j - 1] == b'\t' || b[j - 1] == b'\r') {
        j -= 1;
    }
    j > i + 1 && b[j - 1] == close
}

/// Content start of a footnote-definition line: past the whole `[^label]: `
/// prefix. The label itself renders (as a jump-back link), but the caret
/// must not land inside it — typing there would corrupt the label.
pub fn footnote_def_content_start(src: &str, block: &Block, line: &ByteRange) -> Option<usize> {
    if !matches!(block.kind, BlockKind::FootnoteDef { .. }) {
        return None;
    }
    let b = src.as_bytes();
    let mut le = line.end.min(src.len());
    if le > line.start && b[le - 1] == b'\n' {
        le -= 1;
        if le > line.start && b[le - 1] == b'\r' {
            le -= 1;
        }
    }
    let mut end = line.start;
    for m in &block.markers {
        if m.kind == MarkerKind::Footnote && m.range.start >= line.start && m.range.end <= le + 1 {
            end = end.max(m.range.end);
        }
    }
    if end <= line.start {
        return None;
    }
    while end < le && matches!(b.get(end), Some(b' ') | Some(b'\t')) {
        end += 1;
    }
    Some(end)
}

pub fn scan_line_prefix(src: &str, line_start: usize, line_end: usize) -> LinePrefix {
    let bytes = src.as_bytes();
    let end = line_end.min(src.len());
    let mut pos = line_start.min(end);
    let mut tokens: Vec<PrefixToken> = Vec::new();

    // A line's prefix is a sequence of: indent, then any number of
    // quote/list/heading tokens, each possibly preceded by more indent.
    // We stop at the first thing that is content (every branch below either
    // continues or breaks, so deeply nested quotes are handled without a cap).
    loop {
        // consume indent (spaces; tab counts as one char here)
        let indent_start = pos;
        while pos < end && (bytes[pos] == b' ' || bytes[pos] == b'\t') && !is_nl(bytes[pos]) {
            pos += 1;
        }
        if pos > indent_start {
            tokens.push(PrefixToken::Indent(indent_start..pos));
        }
        if pos >= end || is_nl(bytes[pos]) {
            break;
        }
        // quote marker
        if bytes[pos] == b'>' {
            let start = pos;
            pos += 1;
            if pos < end && bytes[pos] == b' ' {
                pos += 1;
            } else if pos < end && bytes[pos] == b'\t' {
                pos += 1;
            }
            tokens.push(PrefixToken::Quote(start..pos));
            continue;
        }
        // fence
        if bytes[pos] == b'`' || bytes[pos] == b'~' {
            let fence_char = bytes[pos];
            let run_start = pos;
            let mut run = 0;
            while pos < end && bytes[pos] == fence_char {
                run += 1;
                pos += 1;
            }
            if run >= 3 {
                // info string = rest of line (trimmed)
                let info_start = pos;
                let mut info_end = end;
                while info_end > info_start && (bytes[info_end - 1] == b'\n' || bytes[info_end - 1] == b'\r' || bytes[info_end - 1] == b' ') {
                    info_end -= 1;
                }
                // CommonMark: the info string of a BACKTICK fence may not
                // contain a backtick — "``` `x`" is a paragraph with a code
                // span, not a fence. Tilde fences allow any info string.
                if fence_char == b'`' && src[info_start..info_end].contains('`') {
                    break;
                }
                let lang = src[info_start..info_end].trim().to_string();
                tokens.push(PrefixToken::Fence { range: run_start..info_end, lang });
                break;
            }
            break;
        }
        // heading: 0-3 spaces already consumed; 1-6 '#' then space or EOL
        if bytes[pos] == b'#' {
            let start = pos;
            let mut level = 0;
            while pos < end && bytes[pos] == b'#' && level < 7 {
                level += 1;
                pos += 1;
            }
            if level >= 1 && level <= 6 && (pos >= end || bytes[pos] == b' ' || bytes[pos] == b'\t' || is_nl(bytes[pos])) {
                if pos < end && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
                    pos += 1;
                }
                tokens.push(PrefixToken::Heading { range: start..pos, level });
                break;
            }
            break;
        }
        // thematic break as a line: --- *** ___ (only when nothing but indent
        // consumed yet) — checked BEFORE the list marker so "- - -" / "* * *"
        // scan as a rule, matching pulldown-cmark
        if tokens.iter().all(|t| matches!(t, PrefixToken::Indent(_))) {
            if let Some(r) = scan_thematic_break(src, pos, end) {
                tokens.push(PrefixToken::Indent(r)); // reuse Indent slot as "whole line is a rule"
                break;
            }
        }
        // list marker: bullet or ordered
        let marker = scan_list_marker(src, pos, end);
        if let Some((range, kind, task_range)) = marker {
            pos = range.end; // advance past the marker
            tokens.push(PrefixToken::ListMarker { range: range.clone(), kind, task_range });
            // after a list marker, only trailing whitespace belongs to the
            // prefix (spaces AND tabs — a tab there is layout, not content)
            while pos < end && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
                pos += 1;
            }
            // absorb those spaces into the marker range for editing
            if let Some(PrefixToken::ListMarker { range: r, .. }) = tokens.last_mut() {
                r.end = pos;
            }
            break;
        }
        break;
    }

    let prefix_end = tokens.last().map(|t| t.range().end).unwrap_or(line_start);
    LinePrefix { tokens, range: line_start..prefix_end.max(line_start) }
}

/// Try to scan a list marker at `pos`: bullet (`-`/`+`/`*` + space) or
/// ordered (`123.`/`123)` + space), optionally followed by a task marker
/// `[ ]`/`[x]` + space.
fn scan_list_marker(src: &str, mut pos: usize, end: usize) -> Option<(ByteRange, ListKind, Option<ByteRange>)> {
    let bytes = src.as_bytes();
    if pos >= end || is_nl(bytes[pos]) {
        return None;
    }
    let start = pos;
    let kind;
    // CommonMark: a list marker is valid when followed by a space/tab OR
    // directly by the end of the line ("-" / "1." alone are empty items)
    if (bytes[pos] == b'-' || bytes[pos] == b'+' || bytes[pos] == b'*')
        && (pos + 1 >= end
            || is_nl(bytes[pos + 1])
            || bytes[pos + 1] == b' '
            || bytes[pos + 1] == b'\t')
    {
        pos += 1;
        kind = ListKind::Bullet;
    } else {
        // ordered: digits then '.' or ')'
        let mut p = pos;
        let digit_start = p;
        while p < end && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == digit_start || p - digit_start > 9 {
            return None;
        }
        if p >= end || (bytes[p] != b'.' && bytes[p] != b')') {
            return None;
        }
        if p + 1 < end && bytes[p + 1] != b' ' && bytes[p + 1] != b'\t' && !is_nl(bytes[p + 1]) {
            return None;
        }
        let n: u32 = src[digit_start..p].parse().ok()?;
        kind = ListKind::Ordered { start: n, delimiter: bytes[p] as char };
        pos = p + 1;
    }
    // one space after marker
    if pos < end && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
        pos += 1;
    }
    // task list marker: `[ ]` / `[x]` / `[X]` (3 chars) + one space
    let mut task_range = None;
    if pos + 3 <= end && bytes[pos] == b'[' && bytes[pos + 2] == b']' {
        let c = bytes[pos + 1];
        if (c == b' ' || c == b'x' || c == b'X') && pos + 3 < end && (bytes[pos + 3] == b' ' || bytes[pos + 3] == b'\t') {
            task_range = Some(pos..pos + 3);
            pos += 3;
            if pos < end && (bytes[pos] == b' ' || bytes[pos] == b'\t') {
                pos += 1;
            }
        }
    }
    let kind = if let Some(tr) = &task_range {
        let checked = bytes[tr.start + 1] != b' ';
        ListKind::Task { checked }
    } else {
        kind
    };
    Some((start..pos, kind, task_range))
}

/// If the line from `pos` to `end` is a thematic break (`---`, `***`, `___`
/// with optional spaces), return its range.
pub fn scan_thematic_break(src: &str, pos: usize, end: usize) -> Option<ByteRange> {
    let bytes = src.as_bytes();
    let mut p = pos;
    while p < end && bytes[p] == b' ' {
        p += 1;
    }
    if p >= end {
        return None;
    }
    let c = bytes[p];
    if c != b'-' && c != b'*' && c != b'_' {
        return None;
    }
    let mut count = 0;
    while p < end && bytes[p] == c {
        count += 1;
        p += 1;
    }
    if count < 3 {
        return None;
    }
    while p < end && (bytes[p] == b' ' || bytes[p] == b'\t') {
        p += 1;
    }
    if p < end && bytes[p] != b'\n' && bytes[p] != b'\r' {
        return None;
    }
    Some(pos..p)
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// A blank line (paragraph separator) — rendered as vertical space.
    Blank,
    Paragraph,
    Heading { level: u8 },
    /// One list item. `marker` is the item's marker range on its first line.
    ListItem {
        kind: ListKind,
        /// Range of the whole marker incl. task box (`- [ ] `).
        marker: ByteRange,
        /// 1-based index of this item within its list (for numbering).
        index: u32,
        /// Loose-list item (its content is wrapped in Paragraph events, i.e.
        /// the list has blank lines between items): gets paragraph spacing.
        loose: bool,
    },
    CodeBlock {
        fenced: bool,
        lang: String,
        /// The opening fence line's marker range.
        open_fence: ByteRange,
        /// The closing fence's marker range, if present.
        close_fence: Option<ByteRange>,
        /// The code content range (between the fences).
        content: ByteRange,
    },
    Table {
        alignments: Vec<ColumnAlign>,
        /// The delimiter row (`|---|---|`) range.
        delimiter: ByteRange,
        /// The header row range.
        header: ByteRange,
        /// Body row ranges.
        rows: Vec<ByteRange>,
    },
    /// A thematic break (`---`). Range covers the marker.
    Rule { marker: ByteRange },
    /// Raw HTML block — dropped by the sanitizing renderer.
    Html,
    /// A footnote definition (`[^label]: text`). Rendered in a footnotes
    /// section at the end of the document; the `[^` … `]:` markers are
    /// concealed, the label renders as a superscript.
    FootnoteDef { label: String },
}

impl BlockKind {
    pub fn is_list_item(&self) -> bool {
        matches!(self, BlockKind::ListItem { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnAlign {
    Left,
    Center,
    Right,
    None,
}

/// Nesting containers a block sits inside (outermost first), derived from
/// the line prefixes: each `Quote` is one `>`, each `List` one list level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Quote,
    List,
}

/// One leaf block of the document. `range` always starts at a line boundary
/// and includes the trailing newline when present, so blocks partition the
/// source exactly.
/// A GitHub-style callout: a blockquote whose first line starts with
/// `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or `[!CAUTION]`.
/// The tag itself is concealed; the view paints a colored band + label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub fn from_tag(tag: &str) -> Option<CalloutKind> {
        match tag.to_ascii_uppercase().as_str() {
            "NOTE" => Some(CalloutKind::Note),
            "TIP" => Some(CalloutKind::Tip),
            "IMPORTANT" => Some(CalloutKind::Important),
            "WARNING" => Some(CalloutKind::Warning),
            "CAUTION" => Some(CalloutKind::Caution),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            CalloutKind::Note => "Note",
            CalloutKind::Tip => "Tip",
            CalloutKind::Important => "Important",
            CalloutKind::Warning => "Warning",
            CalloutKind::Caution => "Caution",
        }
    }
}

/// Detect a callout on a block: its first line, after any quote/list prefix,
/// must start with `[!TAG]` (case-insensitive) where TAG is a known callout.
/// Returns the kind and the tag's source range (for concealment).
pub fn detect_callout(src: &str, block: &Block) -> Option<(CalloutKind, ByteRange)> {
    if !block.containers.iter().any(|c| matches!(c, Container::Quote)) {
        return None;
    }
    let first = block.lines.first()?;
    let line_end = if first.end > first.start
        && matches!(src.as_bytes().get(first.end - 1), Some(b'\n') | Some(b'\r'))
    {
        first.end - 1
    } else {
        first.end
    };
    let prefix = scan_line_prefix(src, first.start, line_end);
    let cs = prefix.range.end;
    let rest = &src[cs..line_end];
    if !rest.starts_with("[!") {
        return None;
    }
    let close = rest.find(']')?;
    let tag = &rest[2..close];
    // tag must be a bare word (no spaces/brackets)
    if tag.is_empty() || tag.bytes().any(|b| b.is_ascii_whitespace() || b == b'[' || b == b']') {
        return None;
    }
    let kind = CalloutKind::from_tag(tag)?;
    // the tag must be followed by end-of-line or whitespace
    let after = rest.as_bytes().get(close + 1);
    if let Some(b) = after {
        if !b.is_ascii_whitespace() {
            return None;
        }
    }
    Some((kind, cs..cs + close + 1))
}

#[derive(Clone, Debug)]
pub struct Block {
    pub range: ByteRange,
    pub kind: BlockKind,
    pub containers: Vec<Container>,
    /// Line ranges within the block (each includes its trailing `\n` except
    /// possibly the last).
    pub lines: Vec<ByteRange>,
    /// Inline spans (only meaningful for Paragraph / Heading / ListItem).
    pub inlines: Vec<InlineSpan>,
    /// Inline marker ranges to potentially conceal (see `conceal_ranges`).
    pub markers: Vec<MarkerRange>,
}

impl Block {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.range.clone()]
    }

    /// Index of the line (within `lines`) containing byte offset `off`.
    pub fn line_index_at(&self, off: usize) -> usize {
        // half-open per line (a line's trailing newline belongs to the next
        // line), matching contains_caret's block-boundary convention
        for (i, l) in self.lines.iter().enumerate() {
            if off >= l.start && off < l.end {
                return i;
            }
        }
        self.lines.len().saturating_sub(1)
    }

    /// The prefix of the line containing `off`.
    pub fn line_prefix_at<'a>(&self, src: &'a str, off: usize) -> LinePrefix {
        let li = self.line_index_at(off);
        let l = self.lines.get(li).cloned().unwrap_or(self.range.clone());
        let line_end = if l.end > l.start && matches!(src.as_bytes().get(l.end - 1), Some(b'\n') | Some(b'\r')) {
            l.end - 1
        } else {
            l.end
        };
        scan_line_prefix(src, l.start, line_end)
    }

    pub fn contains(&self, off: usize) -> bool {
        off >= self.range.start && off <= self.range.end
    }

    /// Half-open containment used for caret→block lookup: an offset exactly
    /// on a block boundary belongs to the FOLLOWING block.
    pub fn contains_caret(&self, off: usize) -> bool {
        off >= self.range.start && off < self.range.end
    }
}

// ---------------------------------------------------------------------------
// Inline spans
// ---------------------------------------------------------------------------

/// Style flags for an inline span.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Whole link construct range when this span is link text.
    pub link: Option<ByteRange>,
    /// Whole image construct range when this span is image alt text.
    pub image: Option<ByteRange>,
    /// Footnote reference label range.
    pub footnote: Option<ByteRange>,
    /// Math (inline or display) — degraded to a labeled source render.
    pub math: bool,
    /// Underline (from `<u>`).
    pub underline: bool,
    /// Explicit text color override (from `<span style="color:...">`).
    pub color: Option<(u8, u8, u8)>,
}

/// One inline span: a source range rendered with a style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub range: ByteRange,
    pub style: Style,
}

/// Kind of an inline marker (for conceal/reveal + tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkerKind {
    Strong,
    Emphasis,
    Strikethrough,
    Code,
    Link,
    Image,
    HardBreak,
    Footnote,
    /// A link reference definition line (`[label]: url`) — fully concealed.
    LinkDef,
    /// A raw HTML tag (`<b>`, `</i>`, `<br>`, comments…) — always concealed.
    Html,
}

/// A source range that is a markup marker; concealed (rendered zero-width)
/// unless the caret is inside `construct`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerRange {
    pub range: ByteRange,
    /// The whole construct the marker delimits.
    pub construct: ByteRange,
    pub kind: MarkerKind,
}

// ---------------------------------------------------------------------------
// The whole parsed document
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ParsedDoc {
    pub blocks: Vec<Block>,
    /// Resolved destination URLs for link/image constructs, keyed by the
    /// construct's start offset. pulldown-cmark resolves reference-style
    /// links (`[t][label]`) internally; we keep its answer so the view can
    /// render ref-style images and offer the URL popup for ref-style links.
    pub link_urls: std::collections::HashMap<usize, String>,
    /// Order-independent hash of `link_urls` (sum of per-entry hashes), so the
    /// layout cache can tell whether the resolved link/image URLs changed
    /// without re-hashing the map for every block.
    pub link_hash: u64,
    /// Per-block link hash (parallel to `blocks`): sum of the hashes of the
    /// `link_urls` entries that start inside the block. Lets the layout cache
    /// key on "the links this block contains" instead of the whole map, so an
    /// autolink change in one paragraph does not re-layout the document.
    pub block_link_hash: Vec<u64>,
}

impl ParsedDoc {
    pub fn block_at(&self, off: usize) -> Option<usize> {
        for (i, b) in self.blocks.iter().enumerate() {
            if b.contains_caret(off) {
                return Some(i);
            }
        }
        if off == 0 && !self.blocks.is_empty() {
            return Some(0);
        }
        // off == len (end of document): the block with the greatest range end.
        // (FootnoteDef blocks are moved to the END of the vec, so "last in
        // vector order" is not necessarily the last block in the source.)
        self.blocks
            .iter()
            .enumerate()
            .max_by_key(|(_, b)| b.range.end)
            .map(|(i, _)| i)
    }

    /// The block whose range contains `off`; if `off` is in a gap (shouldn't
    /// happen — blocks partition the doc), the following block.
    pub fn block_index_for_offset(&self, off: usize) -> usize {
        self.block_at(off).unwrap_or_else(|| {
            self.blocks
                .iter()
                .position(|b| b.range.start > off)
                .unwrap_or(self.blocks.len().saturating_sub(1))
        })
    }
}

// ---------------------------------------------------------------------------
// Conceal / reveal
// ---------------------------------------------------------------------------

/// Leading-whitespace width of a block's first line — the indent the block
/// inherited from its containers (list item content indent, quote padding).
/// 0 for top-level blocks.
fn container_indent(src: &str, block: &Block) -> usize {
    if block.containers.is_empty() {
        return 0;
    }
    let Some(first) = block.lines.first() else { return 0 };
    let b = src.as_bytes();
    let mut i = first.start;
    let mut n = 0;
    while i < first.end && n < 8 && matches!(b.get(i), Some(b' ') | Some(b'\t')) {
        i += 1;
        n += 1;
    }
    n
}

/// Compute the source ranges to conceal (render zero-width) for `block`,
/// given the caret position (`None` = caret elsewhere → conceal everything).
///
/// Rules (docs/plan.md §3, rusk-style): markup markers are hidden while
/// rendering and reappear when the caret enters the construct. Block prefix
/// tokens (quotes, list markers, heading hashes, fences) are revealed on the
/// caret's own line only.
/// All concealed ranges for a block: everything from [`conceal_ranges`] plus
/// the unescaped table pipes (which the layout conceals separately). Used both
/// by the layout (display build) and by the editing ops, so caret movement
/// and deletion can skip concealed (invisible) characters.
pub fn all_conceal_ranges(block: &Block, src: &str) -> Vec<ByteRange> {
    let mut out = conceal_ranges(block, src, None);
    if matches!(block.kind, BlockKind::Table { .. }) {
        let bytes = src.as_bytes();
        let bstart = block.range.start;
        let mut bend = block.range.end;
        while bend > bstart && matches!(bytes.get(bend - 1), Some(b'\n') | Some(b'\r')) {
            bend -= 1;
        }
        let mut i = bstart;
        while i < bend {
            if bytes[i] == b'|' {
                let mut bs = 0;
                let mut j = i;
                while j > bstart && bytes[j - 1] == b'\\' {
                    bs += 1;
                    j -= 1;
                }
                if bs % 2 == 0 {
                    out.push(i..i + 1);
                }
            }
            i += 1;
        }
    }
    out.sort_by_key(|r| r.start);
    let mut merged: Vec<ByteRange> = Vec::new();
    for r in out {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

/// Ranges of source bytes that are hidden from the display. The view is
/// FULLY rendered at all times — even on the caret's own line — so no marker
/// is ever revealed: block prefixes (heading `#`, list `- `/`1. `/`[ ]`,
/// quote `>`, fences), the rule marker, the table delimiter and pipes, the
/// setext underline, and all inline markers (`**`, `` ` ``, `[](url)` …) are
/// always concealed. Indent (leading spaces) renders as the visible nesting
/// indentation of a block's first line; on pure-indent continuation lines
/// (lazy paragraph continuations) it is concealed like any other marker.
/// `caret` is kept for API compatibility but no longer affects conceal.
pub fn conceal_ranges(block: &Block, src: &str, _caret: Option<usize>) -> Vec<ByteRange> {
    let mut out: Vec<ByteRange> = Vec::new();

    // Block-level prefix tokens, per line. Code blocks are exempt: their
    // content lines are literal (a leading "#" is a comment, not a heading).
    if !matches!(block.kind, BlockKind::CodeBlock { .. }) {
        for (li, line) in block.lines.iter().enumerate() {
            let line_end = if line.end > line.start && matches!(src.as_bytes().get(line.end - 1), Some(b'\n') | Some(b'\r')) {
                line.end - 1
            } else {
                line.end
            };
            let prefix = scan_line_prefix(src, line.start, line_end);
            // A continuation line (not the block's first line) whose prefix is
            // ONLY indent is a lazy paragraph continuation: CommonMark strips
            // that indent, so conceal it — the soft break already renders as a
            // single space. Lines with a real marker (quote/list/heading) keep
            // their indent visible as nesting; the first line keeps its indent
            // as the block's own nesting indentation.
            let pure_indent = !prefix.tokens.is_empty()
                && prefix.tokens.iter().all(|t| matches!(t, PrefixToken::Indent(_)));
            for t in &prefix.tokens {
                if !matches!(t, PrefixToken::Indent(_)) || (li > 0 && pure_indent) {
                    out.push(t.range());
                }
            }
        }
    }

    // A callout's `[!TAG]` marker is always concealed (the view paints a
    // styled label instead) — even on the caret's own line.
    if let Some((_, tag)) = detect_callout(src, block) {
        out.push(tag);
    }

    // A hard break's trailing bytes (two+ spaces/tabs or a backslash right
    // before the newline) are invisible in the render — they ARE the line
    // break — and structural: the caret never rests between them (typing
    // there would silently downgrade the hard break to a soft one). Only
    // prose blocks: a blank line of spaces stays a normal editable line.
    if matches!(
        block.kind,
        BlockKind::Paragraph | BlockKind::Heading { .. } | BlockKind::ListItem { .. } | BlockKind::Html | BlockKind::FootnoteDef { .. }
    ) {
        let b = src.as_bytes();
        for line in &block.lines {
            let line_end = if line.end > line.start && matches!(b.get(line.end - 1), Some(b'\n') | Some(b'\r')) {
                line.end - 1
            } else {
                line.end
            };
            if !matches!(b.get(line_end), Some(b'\n') | Some(b'\r')) {
                continue;
            }
            let mut s = line_end;
            while s > line.start && matches!(b.get(s - 1), Some(b' ') | Some(b'\t')) {
                s -= 1;
            }
            if line_end - s >= 2 {
                out.push(s..line_end);
            } else if s > line.start && b.get(s - 1) == Some(&b'\\') {
                out.push(s - 1..line_end);
            }
        }
    }

    // Special block kinds: fences, rule marker, table delimiter. The fence
    // conceal ranges extend over the adjacent newline so the concealed fence
    // lines leave no empty visual line inside the code block.
    match &block.kind {
        BlockKind::CodeBlock { fenced, open_fence, close_fence, .. } => {
            let mut of = open_fence.clone();
            while of.end < src.len() && matches!(src.as_bytes().get(of.end), Some(b'\n') | Some(b'\r')) {
                of.end += 1;
            }
            out.push(of);
            if let Some(cf) = close_fence {
                let mut cf = cf.clone();
                while cf.start > 0 && matches!(src.as_bytes().get(cf.start - 1), Some(b'\n') | Some(b'\r')) {
                    cf.start -= 1;
                }
                out.push(cf);
            }
            // strip the container indent (block inside a list/quote) so the
            // code aligns with the container's text; indented (non-fenced)
            // code additionally has its own 4-space block marker concealed
            let cont = container_indent(src, block);
            let cap = if *fenced { cont } else { cont + 4 };
            for line in &block.lines {
                let mut i = line.start;
                let mut n = 0;
                while i < line.end && n < cap && matches!(src.as_bytes().get(i), Some(b' ') | Some(b'\t')) {
                    i += 1;
                    n += 1;
                }
                if n > 0 {
                    out.push(line.start..i);
                }
            }
        }
        BlockKind::Rule { marker } => out.push(marker.clone()),
        BlockKind::Table { delimiter, .. } => {
            out.push(delimiter.clone());
            // strip the container indent (table inside a list/quote)
            let cont = container_indent(src, block);
            if cont > 0 {
                for line in &block.lines {
                    let mut i = line.start;
                    let mut n = 0;
                    while i < line.end && n < cont && matches!(src.as_bytes().get(i), Some(b' ') | Some(b'\t')) {
                        i += 1;
                        n += 1;
                    }
                    if n > 0 {
                        out.push(line.start..i);
                    }
                }
            }
        }
        _ => {}
    }
    // Setext headings: the block range spans the title line plus the
    // underline line (`===` / `---`) — conceal from the end of the title
    // text to the block end so the underline never renders as raw text.
    if matches!(block.kind, BlockKind::Heading { .. }) && block.lines.len() > 1 {
        // setext: lines[..len-1] are title lines (a multi-line title is legal),
        // the last line is the `===`/`---` underline — conceal from the end of
        // the LAST title line to the block end so the whole title stays visible
        let last_title = &block.lines[block.lines.len() - 2];
        let mut title_end = last_title.end;
        while title_end > last_title.start && matches!(src.as_bytes().get(title_end - 1), Some(b'\n') | Some(b'\r')) {
            title_end -= 1;
        }
        // trailing whitespace of the title is markup too
        while title_end > last_title.start && matches!(src.as_bytes().get(title_end - 1), Some(b' ') | Some(b'\t')) {
            title_end -= 1;
        }
        out.push(title_end..block.range.end);
    }
    // ATX heading: a closing sequence of `#`s at the end of the title line
    // (`# Title ##`) is markup too — conceal it (only when preceded by
    // whitespace, so `# C#` keeps its content)
    if matches!(block.kind, BlockKind::Heading { .. }) && block.lines.len() == 1 {
        let line = &block.lines[0];
        let mut e = line.end;
        while e > line.start && matches!(src.as_bytes().get(e - 1), Some(b'\n') | Some(b'\r')) {
            e -= 1;
        }
        let mut s = e;
        while s > line.start && src.as_bytes().get(s - 1) == Some(&b'#') {
            s -= 1;
        }
        if e > s && s > line.start && matches!(src.as_bytes().get(s - 1), Some(b' ') | Some(b'\t')) {
            out.push(s..e);
        }
        // trailing whitespace of the title is markup, not content
        let mut ws = e;
        while ws > line.start && matches!(src.as_bytes().get(ws - 1), Some(b' ') | Some(b'\t')) {
            ws -= 1;
        }
        if ws < e {
            out.push(ws..e);
        }
    }
    // Table cells: an escaped pipe `\|` renders as a literal `|` — conceal
    // the backslash (odd run of backslashes before a pipe = escaped)
    if matches!(block.kind, BlockKind::Table { .. }) {
        let b = src.as_bytes();
        let mut i = block.range.start;
        while i + 1 < block.range.end {
            if b[i] == b'\\' && b[i + 1] == b'|' {
                let mut bs = 0;
                let mut j = i;
                while j > block.range.start && b[j - 1] == b'\\' {
                    bs += 1;
                    j -= 1;
                }
                if bs % 2 == 1 {
                    out.push(i..i + 1);
                }
            }
            i += 1;
        }
    }

    // Inline markers: always concealed.
    let html_block = matches!(block.kind, BlockKind::Html);
    for m in &block.markers {
        if html_block && m.kind == MarkerKind::Html {
            // an HTML COMMENT block: conceal the whole comment — body and
            // closing `-->` included — so it never renders as raw text
            if src[m.range.start..m.range.end.min(src.len())].starts_with("<!--") {
                match src[m.range.start..block.range.end].find("-->") {
                    Some(rel) => out.push(m.range.start..m.range.start + rel + 3),
                    None => out.push(m.range.start..block.range.end),
                }
                continue;
            }
            // HTML block: conceal only the TAGS — the text content between
            // them renders as plain text, so the block is never edited blind
            let b = src.as_bytes();
            let mut i = m.range.start;
            while i < m.range.end {
                if b[i] == b'<' && i + 1 < m.range.end {
                    // only a real tag start counts: `<` + letter, `/`, `!`, `?`.
                    // `< 2 && *b*;` in a <script> block is raw text, not a tag
                    let nx = b[i + 1];
                    let tag_start = nx.is_ascii_alphabetic() || nx == b'/' || nx == b'!' || nx == b'?';
                    if tag_start {
                        let mut j = i + 1;
                        while j < m.range.end && b[j] != b'>' && !is_nl(b[j]) {
                            j += 1;
                        }
                        if j < m.range.end {
                            out.push(i..j + 1);
                            i = j + 1;
                            continue;
                        }
                    }
                }
                i += 1;
            }
            continue;
        }
        out.push(m.range.clone());
        if m.kind == MarkerKind::Code {
            // CommonMark code-span rule: when the content has BOTH a leading
            // and a trailing space (and is not all spaces), one of each is
            // stripped — conceal the padding spaces
            let first_end = block
                .markers
                .iter()
                .filter(|mm| mm.construct == m.construct && mm.kind == MarkerKind::Code)
                .map(|mm| mm.range.end)
                .min();
            let last_start = block
                .markers
                .iter()
                .filter(|mm| mm.construct == m.construct && mm.kind == MarkerKind::Code)
                .map(|mm| mm.range.start)
                .max();
            if let (Some(cs), Some(ce)) = (first_end, last_start) {
                if ce >= cs + 2
                    && src.as_bytes().get(cs) == Some(&b' ')
                    && src.as_bytes().get(ce - 1) == Some(&b' ')
                    && !src[cs..ce].bytes().all(|b| b == b' ')
                {
                    out.push(cs..cs + 1);
                    out.push(ce - 1..ce);
                }
            }
        }
    }

    out.sort_by_key(|r| r.start);
    // merge overlapping/adjacent duplicates (fence lines are concealed both by
    // the per-line prefix scan and the special-kind ranges)
    let mut merged: Vec<ByteRange> = Vec::new();
    for r in out {
        if let Some(last) = merged.last_mut() {
            if r.start <= last.end {
                last.end = last.end.max(r.end);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

/// Split a link/image construct `[text](url)` / `![alt](url)` (the whole
/// construct range) into its inner text range and its URL. Byte-scanning for
/// ASCII `[`/`]`/`(`/`)` is UTF-8 safe. Returns `None` if malformed.
/// The visible text range of a link/image construct, in both inline
/// (`[t](u)` / `![t](u)`) and reference (`[t][l]` / `[t]` / `![t][l]`)
/// forms: the bytes between the opening bracket and the first `]`.
pub fn construct_text_range(src: &str, construct: &ByteRange) -> Option<ByteRange> {
    let bytes = src.as_bytes();
    let mut i = construct.start;
    if bytes.get(i) == Some(&b'!') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    let start = i + 1;
    let mut j = start;
    while j < construct.end {
        if bytes[j] == b']' {
            return Some(start..j);
        }
        j += 1;
    }
    None
}

/// Byte range of the alt text inside an image construct (`![alt](url)` or
/// `![alt][label]`), absolute in `src`.
pub fn image_alt_range(src: &str, construct: &ByteRange) -> Option<ByteRange> {
    let bytes = src.as_bytes();
    let mut i = construct.start;
    if bytes.get(i) == Some(&b'!') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    let a0 = i + 1;
    let mut j = a0;
    while j < construct.end && bytes[j] != b']' {
        j += 1;
    }
    if j >= construct.end {
        None
    } else {
        Some(a0..j)
    }
}

pub fn construct_parts(src: &str, construct: &ByteRange) -> Option<(ByteRange, String)> {
    let bytes = src.as_bytes();
    let mut i = construct.start;
    if bytes.get(i) == Some(&b'!') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i += 1;
    let text_start = i;
    while i < construct.end {
        if bytes[i] == b']' && bytes.get(i + 1) == Some(&b'(') {
            break;
        }
        i += 1;
    }
    if i >= construct.end || bytes.get(i) != Some(&b']') {
        return None;
    }
    let text_end = i;
    let url_start = i + 2;
    let mut url_end = construct.end;
    if bytes.get(url_end.wrapping_sub(1)) == Some(&b')') {
        url_end -= 1;
    }
    if url_start > url_end {
        return None;
    }
    // strip an optional title: `url "title"` — cut at the first whitespace
    let raw = &src[url_start..url_end];
    let url = raw.split_whitespace().next().unwrap_or("");
    Some((text_start..text_end, url.to_string()))
}

/// Decode an HTML entity at `start` (where `src[start] == '&'`): a named entity
/// (`&amp;`), decimal (`&#169;`) or hex (`&#xA9;`). Returns the decoded string
/// and the entity's byte length. Unknown entities are left as-is (None).
pub fn decode_entity(src: &str, start: usize, end: usize) -> Option<(String, usize)> {
    let b = src.as_bytes();
    if start >= end || b[start] != b'&' {
        return None;
    }
    let mut i = start + 1;
    let mut hex = false;
    let mut decimal = false;
    if i < end && b[i] == b'#' {
        i += 1;
        decimal = true;
        if i < end && (b[i] == b'x' || b[i] == b'X') {
            hex = true;
            i += 1;
        }
    }
    let name_start = i;
    while i < end && b[i] != b';' && i - start <= 32 {
        i += 1;
    }
    if i >= end || b[i] != b';' || i == name_start {
        return None;
    }
    let name = &src[name_start..i];
    let decoded: String = if decimal {
        let num = if hex {
            u32::from_str_radix(name, 16).ok()?
        } else {
            name.parse::<u32>().ok()?
        };
        char::from_u32(num).unwrap_or('\u{FFFD}').to_string()
    } else {
        let c = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{00A0}',
            "copy" => '\u{00A9}',
            "reg" => '\u{00AE}',
            "trade" => '\u{2122}',
            "hellip" => '\u{2026}',
            "mdash" => '\u{2014}',
            "ndash" => '\u{2013}',
            "lsquo" => '\u{2018}',
            "rsquo" => '\u{2019}',
            "ldquo" => '\u{201C}',
            "rdquo" => '\u{201D}',
            "laquo" => '\u{00AB}',
            "raquo" => '\u{00BB}',
            "times" => '\u{00D7}',
            "divide" => '\u{00F7}',
            "minus" => '\u{2212}',
            "plusmn" => '\u{00B1}',
            "deg" => '\u{00B0}',
            "micro" => '\u{00B5}',
            "para" => '\u{00B6}',
            "sect" => '\u{00A7}',
            "middot" => '\u{00B7}',
            "bull" => '\u{2022}',
            "dagger" => '\u{2020}',
            "Dagger" => '\u{2021}',
            "larr" => '\u{2190}',
            "rarr" => '\u{2192}',
            "uarr" => '\u{2191}',
            "darr" => '\u{2193}',
            "harr" => '\u{2194}',
            "euro" => '\u{20AC}',
            "pound" => '\u{00A3}',
            "yen" => '\u{00A5}',
            "cent" => '\u{00A2}',
            _ => return None,
        };
        c.to_string()
    };
    Some((decoded, i + 1 - start))
}
