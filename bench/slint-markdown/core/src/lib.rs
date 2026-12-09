//! slint-markdown-core — source-first Markdown editor core.
//!
//! Pure Rust, ZERO Slint types: everything here is unit-testable headless.
//! The Slint widget (`ui/widgets/MarkdownEditor.slint` + the glue in `src/`)
//! is only a projection of the state manipulated here. See docs/plan.md.
//!
//! Layers:
//! - [`doc`]: rope document + byte-exact selection + recording mutations
//! - [`undo`]: coalescing transactional undo/redo
//! - [`parse`] / [`model`]: pulldown-cmark with source ranges → blocks/inline spans
//! - [`ops`]: pure editing ops `(doc, selection, ctx)`
//! - [`table`]: GFM table grid round-trip
//! - [`layout`]: parley layout + conceal map + hit-testing (still Slint-free)
//! - [`sanitize`]: render-time HTML/URL sanitization
//! - [`html`]: standalone HTML export (copy/export as HTML)
//! - [`Editor`]: the convenient facade the view drives.

pub mod doc;
pub mod html;
pub mod image;
pub mod layout;
pub mod model;
pub mod ops;
pub mod parse;
pub mod sanitize;
pub mod table;
pub mod undo;

pub use doc::{Doc, Document, Selection};
pub use model::{Block, BlockKind, ParsedDoc, Style};
pub use ops::OpCtx;
pub use undo::{Transaction, UndoStack};

/// The editor facade: document + selection + undo + parse cache.
/// Every mutation goes through `apply`, which records undo automatically.
#[derive(Clone)]
pub struct Editor {
    pub doc: Doc,
    pub sel: Selection,
    pub undo_stack: UndoStack,
    pub ctx: OpCtx,
    drop_seq: u64,
}

impl Editor {
    pub fn new(text: &str) -> Self {
        // normalize CRLF / lone CR to LF once, so doc and ctx always agree
        let normalized;
        let text = if text.contains('\r') {
            normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            normalized.as_str()
        } else {
            text
        };
        let mut doc = Doc::new(text);
        doc.recorder = None;
        Self {
            doc,
            sel: Selection::caret(0),
            undo_stack: UndoStack::new(),
            ctx: OpCtx::new(text),
            drop_seq: 0,
        }
    }

    pub fn source(&self) -> String {
        self.doc.text.text()
    }

    /// Run an op inside a transaction (undo recorded, coalescing by `key`).
    pub fn apply(
        &mut self,
        key: Option<u64>,
        f: impl FnOnce(&mut Doc, &mut Selection, &mut OpCtx),
    ) {
        // snap the selection BEFORE the op: ops slice ctx.src[sel.start()..sel.end()]
        // directly, so a stale or mid-char selection (sel is a pub field) would
        // panic inside the op — the post-op snap below cannot help there
        let snap_to = |o: usize, text: &str| {
            let mut o = o.min(text.len());
            while o > 0 && !text.is_char_boundary(o) {
                o -= 1;
            }
            o
        };
        {
            let text = self.doc.text.text();
            self.sel.anchor = snap_to(self.sel.anchor, &text);
            self.sel.head = snap_to(self.sel.head, &text);
        }
        let sel_before = self.sel;
        self.doc.recorder = Some(Vec::new());
        f(&mut self.doc, &mut self.sel, &mut self.ctx);
        // safety net: an op must never leave the selection mid-char (e.g. a
        // caret inside a marker next to a multi-byte grapheme) — snap both
        // ends down to a char boundary of the new source
        let text = self.doc.text.text();
        let len = text.len();
        let snap = |o: usize| {
            let mut o = o.min(len);
            while o > 0 && !text.is_char_boundary(o) {
                o -= 1;
            }
            o
        };
        self.sel.anchor = snap(self.sel.anchor);
        self.sel.head = snap(self.sel.head);
        let edits = self.doc.take_edits();
        self.doc.recorder = None;
        self.ctx.refresh(&self.doc);
        self.undo_stack.push(Transaction {
            edits,
            sel_before,
            sel_after: self.sel,
            coalesce_key: key,
        });
    }

    /// Run an op without recording undo (e.g. programmatic load).
    pub fn apply_no_undo(&mut self, f: impl FnOnce(&mut Doc, &mut Selection, &mut OpCtx)) {
        // same pre-op snap as apply(): ops slice the source at the selection
        let text = self.doc.text.text();
        let mut o = self.sel.anchor.min(text.len());
        while o > 0 && !text.is_char_boundary(o) { o -= 1; }
        self.sel.anchor = o;
        let mut o = self.sel.head.min(text.len());
        while o > 0 && !text.is_char_boundary(o) { o -= 1; }
        self.sel.head = o;
        self.doc.recorder = None;
        f(&mut self.doc, &mut self.sel, &mut self.ctx);
        self.ctx.refresh(&self.doc);
    }

    pub fn undo(&mut self) -> bool {
        self.doc.recorder = None;
        if let Some(sel) = self.undo_stack.undo(&mut self.doc) {
            self.sel = sel;
            self.ctx.refresh(&self.doc);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        self.doc.recorder = None;
        if let Some(sel) = self.undo_stack.redo(&mut self.doc) {
            self.sel = sel;
            self.ctx.refresh(&self.doc);
            true
        } else {
            false
        }
    }

    pub fn can_undo(&self) -> bool {
        self.undo_stack.can_undo()
    }
    pub fn can_redo(&self) -> bool {
        self.undo_stack.can_redo()
    }

    // ---- convenience wrappers around ops ----

    pub fn insert_text(&mut self, text: &str) {
        let text = text.to_string();
        self.apply(Some(undo::keys::INSERT), |d, s, c| ops::insert_text(d, s, &text, c));
    }

    /// Drop-replacement as ONE undo step: delete the selection the drop
    /// landed on (if any), then insert `text` at `at`. Used by drop_at so a
    /// drop onto a selection undoes atomically like paste/typing-over do.
    pub fn drop_replace(&mut self, replaced: Option<(usize, usize)>, at: usize, text: &str) {
        let text = text.to_string();
        self.drop_seq += 1;
        let key = Some(undo::keys::DROP_BASE.wrapping_add(self.drop_seq));
        self.apply(key, |d, s, c| {
            let mut at = at.min(d.text.len());
            if let Some((a, b)) = replaced {
                *s = Selection::range(a, b);
                // the deletion may expand past the selection (construct
                // markers): map the drop offset through the ACTUAL deleted
                // ranges, or the insert lands at a stale offset
                let deleted = ops::delete_selection(d, s, c);
                for r in &deleted {
                    if at >= r.end {
                        at -= r.end - r.start;
                    } else if at > r.start {
                        at = r.start;
                    }
                }
            }
            s.collapse(at);
            ops::insert_text(d, s, &text, c);
        });
    }

    /// Drop of an image file as ONE undo step (delete selection + insert).
    pub fn drop_replace_image(&mut self, replaced: Option<(usize, usize)>, at: usize, alt: &str, url: &str) {
        let alt = alt.to_string();
        let url = url.to_string();
        self.drop_seq += 1;
        let key = Some(undo::keys::DROP_BASE.wrapping_add(self.drop_seq));
        self.apply(key, |d, s, c| {
            let mut at = at.min(d.text.len());
            if let Some((a, b)) = replaced {
                *s = Selection::range(a, b);
                let deleted = ops::delete_selection(d, s, c);
                for r in &deleted {
                    if at >= r.end {
                        at -= r.end - r.start;
                    } else if at > r.start {
                        at = r.start;
                    }
                }
            }
            s.collapse(at);
            ops::insert_image(d, s, c, &alt, &url);
        });
    }

    /// Insert an image construct `![alt](url)` at the caret (replacing any
    /// selection); the caret lands at the end of the construct, which opens
    /// the URL popup for editing.
    pub fn insert_image(&mut self, alt: &str, url: &str) {
        let alt = alt.to_string();
        let url = url.to_string();
        self.apply(Some(undo::keys::INSERT), |d, s, c| ops::insert_image(d, s, c, &alt, &url));
    }

    pub fn set_image_size(&mut self, construct: std::ops::Range<usize>, w: u32, h: u32) {
        self.apply(Some(undo::keys::INSERT), |d, s, c| {
            ops::set_image_size(d, s, c, construct, w, h)
        });
    }

    pub fn newline(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::insert_newline(d, s, c));
    }

    /// Move the source range `from` to offset `to` (drag-to-move of a
    /// selection), as one undoable transaction.
    pub fn move_range(&mut self, from: std::ops::Range<usize>, to: usize) {
        self.apply(Some(undo::keys::NONE), |d, s, c| {
            ops::move_range(d, s, from.clone(), to, c)
        });
    }

    /// Shift+Enter: a hard line break inside the current block.
    pub fn hard_break(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::insert_hard_break(d, s, c));
    }

    pub fn backspace(&mut self) {
        self.apply(Some(undo::keys::DELETE_BACKWARD), |d, s, c| ops::delete_backward(d, s, c));
    }

    pub fn delete_forward(&mut self) {
        self.apply(Some(undo::keys::DELETE_FORWARD), |d, s, c| ops::delete_forward(d, s, c));
    }

    pub fn move_left(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_left(d, s, c, select));
    }
    pub fn move_right(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_right(d, s, c, select));
    }
    pub fn move_word_left(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_word_left(d, s, c, select));
    }
    pub fn move_word_right(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_word_right(d, s, c, select));
    }
    pub fn move_line_start(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_line_start(d, s, c, select));
    }
    pub fn move_line_end(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_line_end(d, s, c, select));
    }
    pub fn move_doc_start(&mut self, select: bool) {
        self.apply(None, |d, s, c| ops::move_doc_start(d, s, c, select));
    }
    pub fn move_doc_end(&mut self, select: bool) {
        self.apply(None, |d, s, _| ops::move_doc_end(d, s, select));
    }
    pub fn select_all(&mut self) {
        self.apply(None, |d, s, _| ops::select_all(d, s));
    }
    pub fn select_word(&mut self) {
        self.apply(None, |d, s, c| ops::select_word(d, s, c));
    }

    /// Select the whole source line containing the caret (triple-click),
    /// excluding the trailing newline.
    pub fn select_line(&mut self) {
        self.apply(None, |d, s, c| ops::select_line(d, s, c));
    }

    pub fn select_block(&mut self) {
        self.apply(None, |d, s, c| ops::select_block(d, s, c));
    }

    pub fn toggle_strong(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_strong(d, s, c));
    }
    pub fn toggle_emphasis(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_emphasis(d, s, c));
    }
    pub fn toggle_strikethrough(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_strikethrough(d, s, c));
    }
    pub fn toggle_inline_code(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_inline_code(d, s, c));
    }
    pub fn toggle_link(&mut self, url: &str) {
        let url = url.to_string();
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_link(d, s, &url, c));
    }
    pub fn toggle_image(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_image(d, s, c));
    }
    pub fn cycle_heading(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::cycle_heading(d, s, c));
    }
    pub fn set_heading(&mut self, level: u8) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::set_heading(d, s, level, c));
    }
    pub fn toggle_bullet_list(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| {
            ops::toggle_list(d, s, model::ListKind::Bullet, c)
        });
    }
    pub fn toggle_ordered_list(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| {
            ops::toggle_list(d, s, model::ListKind::Ordered { start: 1, delimiter: '.' }, c)
        });
    }
    pub fn toggle_task_list(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| {
            ops::toggle_list(d, s, model::ListKind::Task { checked: false }, c)
        });
    }
    pub fn toggle_task_check(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_task_check(d, s, c));
    }
    pub fn toggle_quote(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::toggle_quote(d, s, c));
    }
    pub fn indent(&mut self, outdent: bool) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::indent_lines(d, s, outdent, c));
    }
    /// Move the caret's line(s) up/down (Ctrl+Shift+Up/Down, Alt+Up/Down).
    pub fn move_line(&mut self, up: bool) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::move_lines(d, s, c, up));
    }
    /// Duplicate the caret's line(s) below (Ctrl+Shift+D).
    pub fn duplicate_line(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::duplicate_line(d, s, c));
    }
    /// Delete the caret's line(s) (Ctrl+Shift+K); in tables, the caret's row.
    pub fn delete_line(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::delete_line(d, s, c));
    }
    pub fn insert_rule(&mut self) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::insert_rule(d, s, c));
    }
    pub fn insert_code_fence(&mut self, lang: &str) {
        let lang = lang.to_string();
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::insert_code_fence(d, s, &lang, c));
    }
    pub fn insert_table(&mut self, rows: usize, cols: usize) {
        self.apply(Some(undo::keys::NONE), |d, s, c| ops::insert_table(d, s, c, rows, cols));
    }
    pub fn table_enter(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_enter(d, s, c, bi));
        }
    }
    pub fn table_tab(&mut self, back: bool) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_move_cell(d, s, c, bi, back));
        }
    }
    pub fn table_add_row(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_add_row(d, s, c, bi));
        }
    }
    pub fn table_remove_row(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_remove_row(d, s, c, bi));
        }
    }
    pub fn table_add_column(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_add_column(d, s, c, bi));
        }
    }
    pub fn table_remove_column(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_remove_column(d, s, c, bi));
        }
    }
    /// Delete the whole table the caret is in.
    pub fn table_remove(&mut self) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_remove(d, s, c, bi));
        }
    }
    pub fn table_set_align(&mut self, align: crate::model::ColumnAlign) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_set_column_align(d, s, c, bi, align));
        }
    }
    pub fn table_set_col_width(&mut self, chars: usize) {
        let bi = ops::in_table(&self.ctx, self.sel.head);
        if let Some(bi) = bi {
            self.apply(Some(undo::keys::NONE), |d, s, c| ops::table_set_column_width(d, s, c, bi, chars));
        }
    }

    /// Selected text (for clipboard copy).
    pub fn selected_text(&self) -> String {
        self.doc.text.slice(self.sel.ordered_range())
    }

    /// Type a single character, auto-pairing brackets/quotes/backtick.
    pub fn type_char(&mut self, ch: char) {
        let paired = std::cell::Cell::new(false);
        self.apply(Some(undo::keys::INSERT), |d, s, c| {
            if ops::insert_char_paired(d, s, ch, c) {
                paired.set(true);
            }
        });
        if !paired.get() {
            let mut buf = [0u8; 4];
            let text = ch.encode_utf8(&mut buf).to_string();
            self.apply(Some(undo::keys::INSERT), |d, s, c| ops::insert_text(d, s, &text, c));
        }
    }

    /// Replace the selection with `text` (paste).
    pub fn paste(&mut self, text: &str) {
        let text = text.to_string();
        self.apply(Some(undo::keys::INSERT), |d, s, c| ops::insert_text(d, s, &text, c));
    }

    /// The link/image construct at the caret, if any:
    /// (kind, construct range, text range, url).
    pub fn link_at_caret(
        &self,
    ) -> Option<(crate::model::MarkerKind, std::ops::Range<usize>, std::ops::Range<usize>, String)> {
        ops::link_at(&self.ctx, self.sel.head)
    }

    /// The link/image construct at an arbitrary offset (not just the caret).
    pub fn link_at_offset(
        &self,
        off: usize,
    ) -> Option<(crate::model::MarkerKind, std::ops::Range<usize>, std::ops::Range<usize>, String)> {
        ops::link_at(&self.ctx, off)
    }

    /// If `off` is inside a footnote reference `[^label]`, return the caret
    /// offset of the matching footnote definition's label (click-to-jump).
    /// Visible text of the definition for the footnote reference at `off`
    /// (for hover previews), whitespace-collapsed and truncated.
    pub fn footnote_def_text(&self, off: usize) -> Option<String> {
        let src = self.ctx.src.clone();
        let parsed = &self.ctx.parsed;
        let (_, block) = self.ctx.block_at(off);
        for sp in &block.inlines {
            if sp.style.footnote.is_some() && off >= sp.range.start && off <= sp.range.end {
                let r = sp.range.clone();
                if r.end < r.start + 4 {
                    continue;
                }
                let label = &src[r.start + 2..r.end - 1];
                for b in &parsed.blocks {
                    if let crate::model::BlockKind::FootnoteDef { label: l } = &b.kind {
                        if l == label {
                            // content start = end of the concealed `[^` .. `]: ` markers
                            let mut content_start = b.range.start;
                            for m in &b.markers {
                                if m.kind == crate::model::MarkerKind::Footnote && m.range.start >= b.range.start {
                                    content_start = content_start.max(m.range.end);
                                }
                            }
                            let raw = src.get(content_start..b.range.end)?;
                            let text: String = raw
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            let truncated: String = text.chars().take(140).collect();
                            return Some(truncated);
                        }
                    }
                }
            }
        }
        None
    }

    pub fn footnote_def_target(&self, off: usize) -> Option<usize> {
        let src = self.ctx.src.clone();
        let parsed = &self.ctx.parsed;
        let (_, block) = self.ctx.block_at(off);
        // click on a footnote definition's label: jump back to the first ref
        if let crate::model::BlockKind::FootnoteDef { label } = &block.kind {
            if off >= block.range.start && off < block.range.start + 2 + label.len() {
                for b in &parsed.blocks {
                    for sp in &b.inlines {
                        if let Some(fr) = &sp.style.footnote {
                            let r = fr.clone();
                            if r.end - r.start >= 4 && &src[r.start + 2..r.end - 1] == label {
                                return Some(r.start);
                            }
                        }
                    }
                }
                return None;
            }
        }
        for sp in &block.inlines {
            if sp.style.footnote.is_some() && off >= sp.range.start && off <= sp.range.end {
                let r = sp.range.clone();
                if r.end - r.start >= 4 {
                    let label = &src[r.start + 2..r.end - 1];
                    for b in &parsed.blocks {
                        if let crate::model::BlockKind::FootnoteDef { label: l } = &b.kind {
                            if l == label {
                                // land on the visible label inside the def
                                return Some(b.range.start + 2);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// Replace the URL of an existing link construct.
    pub fn set_link_url(&mut self, construct: &std::ops::Range<usize>, url: &str) {
        let construct = construct.clone();
        let url = url.to_string();
        self.apply(Some(undo::keys::INSERT), |d, s, c| ops::set_link_url(d, s, &construct, &url, c));
    }

    /// Remove a link construct, keeping its text.
    pub fn remove_link(&mut self, construct: &std::ops::Range<usize>) {
        let construct = construct.clone();
        self.apply(Some(undo::keys::DELETE_BACKWARD), |d, s, c| ops::remove_link(d, s, &construct, c));
    }

    /// Set the alt text of an image (or text of a link) construct.
    pub fn set_construct_alt(&mut self, construct: &std::ops::Range<usize>, alt: &str) {
        let construct = construct.clone();
        let alt = alt.to_string();
        self.apply(Some(undo::keys::INSERT), |d, s, c| ops::set_construct_alt(d, s, &construct, &alt, c));
    }
}

impl Editor {
    /// All visible matches of `query` (case-insensitive) as source ranges.
    pub fn find_ranges(&self, query: &str) -> Vec<std::ops::Range<usize>> {
        ops::find_ranges(&self.ctx, query)
    }

    /// Find with options: match_case / whole_word.
    pub fn find_ranges_opts(&self, query: &str, match_case: bool, whole_word: bool) -> Vec<std::ops::Range<usize>> {
        ops::find_ranges_opts(&self.ctx, query, match_case, whole_word)
    }

    /// Replace one range with plain text.
    pub fn replace_range(&mut self, range: &std::ops::Range<usize>, text: &str) {
        let range = range.clone();
        let text = text.to_string();
        self.apply(Some(undo::keys::DELETE_BACKWARD), |d, s, c| {
            ops::replace_range(d, s, &range, &text, c)
        });
    }

    /// Replace all matches of `query` with `text`; returns the count.
    pub fn replace_all(&mut self, query: &str, text: &str) -> usize {
        let query = query.to_string();
        let text = text.to_string();
        let mut n = 0;
        self.apply(Some(undo::keys::DELETE_BACKWARD), |d, s, c| {
            n = ops::replace_all(d, s, &query, &text, c);
        });
        n
    }
}
