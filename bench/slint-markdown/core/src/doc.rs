//! Document store: a rope of UTF-8 text with byte-exact offset math and
//! grapheme/word-aware boundary helpers. All offsets everywhere in the crate
//! are **byte offsets** into the source string (this matches Slint's
//! `TextInput` `cursor-position-byte-offset`, which the view layer relies on).

use ropey::Rope;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// The Markdown source string, stored as a rope so edits are cheap.
#[derive(Clone, Debug, Default)]
pub struct Document {
    rope: Rope,
}

impl Document {
    pub fn new(text: &str) -> Self {
        // Normalize line endings at the boundary: a CRLF (or lone-CR) file
        // loads as LF so editing never strands a stray `\r` mid-line
        let normalized;
        let text = if text.contains('\r') {
            normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            normalized.as_str()
        } else {
            text
        };
        Self { rope: Rope::from_str(text) }
    }

    /// The full source as an owned `String` (callers should prefer slices).
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Borrow the source as a `&str` (rope guarantees a single contiguous
    /// chunk is not guaranteed, so this materializes; for hot paths use
    /// [`Document::line_str`] / small slices).
    pub fn as_str(&self) -> String {
        self.rope.to_string()
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    /// Clamp a byte offset to a char boundary within `[0, len]`.
    pub fn clamp_boundary(&self, mut off: usize) -> usize {
        let len = self.len();
        if off >= len {
            return len;
        }
        // walk back to a char boundary
        let s = self.rope.to_string();
        while off > 0 && !s.is_char_boundary(off) {
            off -= 1;
        }
        off
    }

    /// The source text of `range` (byte range) as an owned string. Both ends
    /// are clamped to the document length AND to char boundaries (ropey's
    /// byte_slice panics on a mid-char range).
    pub fn slice(&self, range: Range<usize>) -> String {
        let s = self.clamp_boundary(range.start.min(self.len()));
        let e = self.clamp_boundary(range.end.min(self.len()));
        if s >= e {
            return String::new();
        }
        self.rope.byte_slice(s..e).to_string()
    }

    /// The source text of the line containing byte offset `off`.
    pub fn line_str(&self, off: usize) -> String {
        let off = off.min(self.len());
        let line_idx = self.rope.byte_to_line(off);
        self.rope.line(line_idx).to_string()
    }

    /// Byte range of the line (including its trailing `\n` if any)
    /// containing byte offset `off`.
    pub fn line_range(&self, off: usize) -> Range<usize> {
        let off = off.min(self.len());
        let line_idx = self.rope.byte_to_line(off);
        let start = self.rope.line_to_byte(line_idx);
        let end = if line_idx + 1 < self.rope.len_lines() {
            self.rope.line_to_byte(line_idx + 1)
        } else {
            self.rope.len_bytes()
        };
        start..end
    }

    pub fn insert(&mut self, at: usize, text: &str) {
        let at = self.clamp_boundary(at);
        let char_idx = self.rope.byte_to_char(at);
        self.rope.insert(char_idx, text);
    }

    pub fn delete(&mut self, range: Range<usize>) {
        let s = self.clamp_boundary(range.start);
        let e = self.clamp_boundary(range.end).max(s);
        if s < e {
            self.rope.remove(self.rope.byte_to_char(s)..self.rope.byte_to_char(e));
        }
    }

    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        let s = self.clamp_boundary(range.start);
        let e = self.clamp_boundary(range.end).max(s);
        if s < e {
            self.rope.remove(self.rope.byte_to_char(s)..self.rope.byte_to_char(e));
        }
        let char_idx = self.rope.byte_to_char(s);
        self.rope.insert(char_idx, text);
    }

    // ---- boundary helpers (grapheme / word) ----

    /// Largest grapheme-cluster boundary `<= off`.
    pub fn prev_grapheme_boundary(&self, off: usize) -> usize {
        let off = off.min(self.len());
        let s = self.rope.to_string();
        if off == 0 {
            return 0;
        }
        let mut end = off;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        for (start, _) in s[..end].grapheme_indices(true).rev() {
            return start;
        }
        0
    }

    /// Smallest grapheme-cluster boundary `> off` (so a caret mid-cluster
    /// moves past the whole cluster, never into the middle of it).
    pub fn next_grapheme_boundary(&self, off: usize) -> usize {
        let off = off.min(self.len());
        let s = self.rope.to_string();
        for (i, _) in s.grapheme_indices(true) {
            if i > off {
                return i;
            }
        }
        s.len()
    }

    /// All word-start boundaries of the document (for Ctrl+Left/Right).
    fn word_starts(&self) -> Vec<usize> {
        let s = self.rope.to_string();
        let bytes = s.as_bytes();
        let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
        let mut out = Vec::new();
        for (i, w) in s.split_word_bound_indices() {
            let _ = w;
            let before = if i == 0 { b' ' } else { bytes[i - 1] };
            let at = bytes.get(i).copied().unwrap_or(b' ');
            if !is_word(before) && is_word(at) {
                out.push(i);
            }
        }
        out
    }

    /// Largest word-start boundary strictly before `off` (Ctrl+Left).
    pub fn prev_word_boundary(&self, off: usize) -> usize {
        let off = off.min(self.len());
        self.word_starts().into_iter().filter(|&b| b < off).max().unwrap_or(0)
    }

    /// Smallest word-start boundary strictly after `off` (Ctrl+Right).
    pub fn next_word_boundary(&self, off: usize) -> usize {
        let off = off.min(self.len());
        let len = self.len();
        self.word_starts().into_iter().find(|&b| b > off).unwrap_or(len)
    }

    /// The word (as a byte range) containing `off`, if the char at `off` is a
    /// word char; expands over word chars only, always on char boundaries.
    pub fn word_range_at(&self, off: usize) -> Option<Range<usize>> {
        let s = self.rope.to_string();
        let off = off.min(s.len());
        if !s.is_char_boundary(off) {
            return None;
        }
        let bytes = s.as_bytes();
        let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
        if off >= bytes.len() || !is_word(bytes[off]) {
            return None; // caret on whitespace/punctuation: no word to wrap
        }
        // walk back char by char
        let mut lo = off;
        while lo > 0 {
            let b = self.prev_char_boundary(&s, lo);
            if b >= lo || !is_word(bytes[b]) {
                break;
            }
            lo = b;
        }
        // walk forward char by char
        let mut hi = off;
        while hi < bytes.len() {
            if !is_word(bytes[hi]) {
                break;
            }
            hi = self.next_char_boundary(&s, hi);
        }
        if lo < hi {
            Some(lo..hi)
        } else {
            None
        }
    }

    /// Whitespace-delimited "word" at `off` (for double-click select): the
    /// maximal run of non-whitespace characters around the offset — extends
    /// left and right up to the next whitespace character on each side.
    pub fn ws_word_range_at(&self, off: usize) -> Option<Range<usize>> {
        let s = self.rope.to_string();
        let off = off.min(s.len());
        if !s.is_char_boundary(off) {
            return None;
        }
        let is_ws = |c: char| c.is_whitespace();
        let c_at = s[off..].chars().next();
        let c_before = s[..off].chars().next_back();
        if c_at.map(is_ws).unwrap_or(true) && c_before.map(is_ws).unwrap_or(true) {
            return None; // caret on whitespace (or at a doc edge): nothing to select
        }
        let mut lo = off;
        for (i, c) in s[..off].char_indices().rev() {
            if is_ws(c) {
                break;
            }
            lo = i;
        }
        let mut hi = off;
        for (i, c) in s[off..].char_indices() {
            if is_ws(c) {
                break;
            }
            hi = off + i + c.len_utf8();
        }
        if lo < hi {
            Some(lo..hi)
        } else {
            None
        }
    }

    fn prev_char_boundary(&self, s: &str, off: usize) -> usize {
        let mut b = off.saturating_sub(1);
        while b > 0 && !s.is_char_boundary(b) {
            b -= 1;
        }
        b
    }

    fn next_char_boundary(&self, s: &str, off: usize) -> usize {
        let mut b = off + 1;
        while b < s.len() && !s.is_char_boundary(b) {
            b += 1;
        }
        b.min(s.len())
    }
}

/// A selection: `anchor` is where the selection started, `head` is the caret.
/// Both are byte offsets; `head` may be < `anchor` (backwards selection).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }

    pub fn range(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    /// Ordered start (min) of the selection.
    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    /// Ordered end (max) of the selection.
    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Collapse to a caret at `off`.
    pub fn collapse(&mut self, off: usize) {
        self.anchor = off;
        self.head = off;
    }

    /// Set the caret (`head`), keeping the anchor — i.e. extend/shrink.
    pub fn set_head(&mut self, off: usize) {
        self.head = off;
    }

    /// True if `off` lies within `[start, end]` (inclusive on both ends:
    /// a caret sitting exactly on a construct boundary counts as "inside"
    /// for conceal/reveal purposes — Typora reveals markers at the edge).
    pub fn contains_inclusive(&self, off: usize) -> bool {
        off >= self.start() && off <= self.end()
    }

    pub fn ordered_range(&self) -> Range<usize> {
        self.start()..self.end()
    }
}

/// A mutable document that also records inverse edits into an optional
/// transaction recorder (used by `undo`). Ops in `ops.rs` go through this
/// so every mutation is automatically undoable.
#[derive(Debug)]
#[derive(Clone)]
pub struct Doc {
    pub text: Document,
    /// Inverse edits of the currently-open transaction, if recording.
    pub recorder: Option<Vec<crate::undo::InverseEdit>>,
    /// Bumped on every mutation (insert/delete/replace); `OpCtx::refresh`
    /// uses it to skip reparsing when nothing changed since the last refresh.
    pub version: u64,
}

/// One recorded inverse edit: "replace `[start, start + new.len())` with
/// `old`" undoes "replace `[start, end)` with `new`".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedEdit {
    pub start: usize,
    pub end: usize,
    pub old: String,
    pub new: String,
}

impl Doc {
    pub fn new(text: &str) -> Self {
        Self { text: Document::new(text), recorder: None, version: 0 }
    }

    pub fn with_recorder(text: &str) -> Self {
        Self { text: Document::new(text), recorder: Some(Vec::new()), version: 0 }
    }

    pub fn take_edits(&mut self) -> Vec<crate::undo::InverseEdit> {
        match &mut self.recorder {
            Some(r) => r.drain(..).collect(),
            None => Vec::new(),
        }
    }

    fn record(&mut self, start: usize, end: usize, old: String, new: String) {
        if let Some(r) = &mut self.recorder {
            r.push(crate::undo::InverseEdit { start, end, old, new });
        }
    }

    pub fn insert(&mut self, at: usize, text: &str) {
        let at = self.text.clamp_boundary(at);
        self.record(at, at, String::new(), text.to_string());
        self.text.insert(at, text);
        self.version += 1;
    }

    pub fn delete(&mut self, range: Range<usize>) {
        let s = self.text.clamp_boundary(range.start);
        let e = self.text.clamp_boundary(range.end).max(s);
        if s < e {
            let old = self.text.slice(s..e);
            self.record(s, e, old, String::new());
            self.text.delete(s..e);
            self.version += 1;
        }
    }

    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        let s = self.text.clamp_boundary(range.start);
        let e = self.text.clamp_boundary(range.end).max(s);
        if s == e && text.is_empty() {
            return;
        }
        let old = self.text.slice(s..e);
        self.record(s, e, old, text.to_string());
        self.text.replace(s..e, text);
        self.version += 1;
    }
}
