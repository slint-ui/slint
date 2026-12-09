//! Transactional, coalescing undo/redo.
//!
//! Every editing op runs inside a [`Transaction`]: the inverse edits are
//! recorded as the document is mutated (see [`crate::doc::Doc`]), and the
//! transaction also snapshots the selection before/after so undo restores
//! the caret exactly. Consecutive character insertions/deletions at
//! contiguous positions coalesce into one transaction (so "undo" removes a
//! typed run, not one letter), matching the behavior of native editors.

use crate::doc::{Doc, Selection};
use std::ops::Range;

/// Inverse of "replace `[start,end)` with `new`": replace
/// `[start, start + new.len())` with `old`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InverseEdit {
    pub start: usize,
    pub end: usize,
    pub old: String,
    pub new: String,
}

#[derive(Clone, Debug, Default)]
pub struct Transaction {
    pub edits: Vec<InverseEdit>,
    pub sel_before: Selection,
    pub sel_after: Selection,
    /// Coalescing key: transactions with the same key whose edits are
    /// contiguous with the previous transaction's edits get merged.
    pub coalesce_key: Option<u64>,
}

impl Transaction {
    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }
}

#[derive(Debug, Default)]
#[derive(Clone)]
pub struct UndoStack {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
}

/// Coalescing keys for the op kinds that should merge while typing.
pub mod keys {
    pub const INSERT: u64 = 1;
    pub const DELETE_BACKWARD: u64 = 2;
    pub const DELETE_FORWARD: u64 = 3;
    pub const NONE: u64 = u64::MAX;
    /// Base for per-drop unique coalesce keys (each drop is its own undo step).
    pub const DROP_BASE: u64 = 0xFFFF_0000_0000_0000;
}

impl UndoStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a finished transaction onto the undo stack, coalescing with the
    /// previous one when `key` matches and the edits are contiguous.
    pub fn push(&mut self, mut tx: Transaction) {
        if tx.is_empty() {
            return;
        }
        self.redo.clear();
        let coalesce = match (tx.coalesce_key, self.undo.last()) {
            (Some(k), Some(last)) if Some(k) == last.coalesce_key && k != keys::NONE => {
                // Coalesce only if the caret did not move between the two
                // transactions (last.sel_after == tx.sel_before) AND the edits
                // are contiguous: forward inserts continue at the end of the
                // previous insert (f.start == l.start + l.new.len()); backward
                // deletes chain when the new edit's original range ends where
                // the previous one started (f.end == l.start); forward deletes
                // repeat at the same offset (f.start == l.start && f.end == l.end).
                let same_caret = last.sel_after == tx.sel_before;
                let contiguous = match (last.edits.last(), tx.edits.first()) {
                    (Some(l), Some(f)) => {
                        f.start == l.start + l.new.len()
                            || f.end == l.start
                            || (f.start == l.start && f.end == l.end)
                    }
                    _ => false,
                };
                same_caret && contiguous
            }
            _ => false,
        };
        if coalesce {
            if let Some(last) = self.undo.last_mut() {
                last.edits.append(&mut tx.edits);
                last.sel_after = tx.sel_after;
                return;
            }
        }
        self.undo.push(tx);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo the last transaction. Returns the selection to restore.
    pub fn undo(&mut self, doc: &mut Doc) -> Option<Selection> {
        let tx = self.undo.pop()?;
        for e in tx.edits.iter().rev() {
            let new_end = e.start + e.new.len();
            doc.replace(e.start..new_end, &e.old);
        }
        self.redo.push(tx.clone());
        Some(tx.sel_before)
    }

    /// Redo the last undone transaction. Returns the selection to restore.
    pub fn redo(&mut self, doc: &mut Doc) -> Option<Selection> {
        let tx = self.redo.pop()?;
        for e in &tx.edits {
            doc.replace(e.start..e.end, &e.new);
        }
        self.undo.push(tx.clone());
        Some(tx.sel_after)
    }

    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Test helper: ranges of the undo stack edits.
    pub fn debug_ranges(&self) -> Vec<Range<usize>> {
        self.undo
            .iter()
            .flat_map(|t| t.edits.iter().map(|e| e.start..e.end))
            .collect()
    }
}

impl UndoStack {
    /// Debug: dump all transactions (oldest first) with their edits.
    pub fn debug_dump(&self) -> String {
        let mut s = String::new();
        for (i, t) in self.undo.iter().enumerate() {
            s.push_str(&format!("tx{i} key={:?} sel {:?}->{:?}\n", t.coalesce_key, t.sel_before, t.sel_after));
            for e in &t.edits {
                s.push_str(&format!("   edit {}..{} old={:?} new={:?}\n", e.start, e.end, e.old, e.new));
            }
        }
        s
    }
}
