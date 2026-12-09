//! Round-trip fuzz + invariant tests (docs/plan.md §7): random op sequences
//! must keep offsets valid, blocks partitioning the source, and undo must
//! restore the source byte-exactly.

use slint_markdown_core::doc::Selection;
use slint_markdown_core::parse::parse;
use slint_markdown_core::Editor;

/// Deterministic PRNG (xorshift64*).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, v: &'a [&'a str]) -> &'a str {
        v[self.below(v.len())]
    }
}

const FRAGMENTS: &[&str] = &[
    "a", "b", " ", "hello", "world", "\n", "**", "*", "`", "~~", "[", "]", "(", ")",
    "# ", "- ", "1. ", "> ", "```", "|", "- [ ] ", "text ", "é", "👨‍👩‍👧", "x",
];

fn random_doc(rng: &mut Rng) -> String {
    let n = 1 + rng.below(12);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(rng.pick(FRAGMENTS));
    }
    s
}

fn check_invariants(ed: &Editor, ctx: &str) {
    let src = ed.source();
    assert_eq!(src, ed.ctx.src, "ctx in sync");
    // selection in bounds, on char boundaries
    let len = src.len();
    for off in [ed.sel.anchor, ed.sel.head] {
        assert!(off <= len, "offset {off} <= len {len}");
        assert!(src.is_char_boundary(off), "offset {off} on char boundary");
    }
    // blocks partition the source
    let parsed = parse(&src);
    let mut covered = 0;
    for b in &parsed.blocks {
        assert_eq!(b.range.start, covered, "blocks contiguous in {src:?}");
        covered = b.range.end;
    }
    assert_eq!(covered, len, "blocks cover source in {src:?}");
    let _ = ctx;
}

#[test]
fn fuzz_random_ops_undo_restores_byte_exact() {
    for seed in 1..40u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let mut ed = Editor::new(&random_doc(&mut rng));
        ed.sel = Selection::caret(ed.source().len() / 2);
        let original = ed.source();
        for _ in 0..60 {
            let len = ed.source().len();
            let caret = if len == 0 { 0 } else { rng.below(len + 1) };
            // make sure caret is on a char boundary
            let mut c = caret;
            let s = ed.source();
            while c > 0 && !s.is_char_boundary(c) {
                c -= 1;
            }
            ed.sel = Selection::caret(c);
            match rng.below(10) {
                0 => ed.insert_text(rng.pick(FRAGMENTS)),
                1 => ed.backspace(),
                2 => ed.delete_forward(),
                3 => ed.newline(),
                4 => ed.move_left(rng.below(2) == 0),
                5 => ed.move_right(rng.below(2) == 0),
                6 => ed.toggle_strong(),
                7 => ed.toggle_emphasis(),
                8 => ed.set_heading(1 + rng.below(6) as u8),
                _ => ed.toggle_quote(),
            }
            check_invariants(&ed, "fuzz");
        }
        // undo-all must return byte-exactly to the original document
        let final_src = ed.source();
        while ed.undo() {}
        assert_eq!(ed.source(), original, "undo-all must restore original (seed {seed})");
        // redo-all must return to the final document
        while ed.redo() {}
        assert_eq!(ed.source(), final_src, "redo-all must restore final (seed {seed})");
    }
}

#[test]
fn fuzz_interleaved_undo_redo_keeps_invariants() {
    for seed in 100..140u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let mut ed = Editor::new(&random_doc(&mut rng));
        ed.sel = Selection::caret(ed.source().len() / 2);
        for _ in 0..60 {
            let len = ed.source().len();
            let caret = if len == 0 { 0 } else { rng.below(len + 1) };
            let mut c = caret;
            let s = ed.source();
            while c > 0 && !s.is_char_boundary(c) {
                c -= 1;
            }
            ed.sel = Selection::caret(c);
            match rng.below(12) {
                0 => ed.insert_text(rng.pick(FRAGMENTS)),
                1 => ed.backspace(),
                2 => ed.delete_forward(),
                3 => ed.newline(),
                4 => ed.move_left(rng.below(2) == 0),
                5 => ed.move_right(rng.below(2) == 0),
                6 => ed.toggle_strong(),
                7 => ed.toggle_emphasis(),
                8 => ed.set_heading(1 + rng.below(6) as u8),
                9 => ed.toggle_quote(),
                10 => {
                    if rng.below(2) == 0 {
                        ed.undo();
                    } else {
                        ed.redo();
                    }
                }
                _ => ed.toggle_bullet_list(),
            }
            check_invariants(&ed, "fuzz-undo");
        }
        // after any sequence of interleaved undo/redo, undo-all + redo-all
        // must be consistent: redo-all result must equal the source obtained
        // by applying all transactions that were ever pushed and not undone.
        // We check the weaker but still strong invariant: undo-all then redo-all
        // is a fixed point (doing it twice changes nothing).
        let mut ed2 = ed.clone();
        while ed2.undo() {}
        while ed2.redo() {}
        let once = ed2.source();
        while ed2.undo() {}
        while ed2.redo() {}
        assert_eq!(ed2.source(), once, "undo/redo must be a fixed point (seed {seed})");
    }
}

#[test]
fn fuzz_pure_moves_are_byte_stable() {
    for seed in 100..130u64 {
        let mut rng = Rng(seed | 1);
        let mut ed = Editor::new(&random_doc(&mut rng));
        let original = ed.source();
        ed.sel = Selection::caret(rng.below(original.len() + 1));
        for _ in 0..40 {
            match rng.below(8) {
                0 => ed.move_left(rng.below(2) == 0),
                1 => ed.move_right(rng.below(2) == 0),
                2 => ed.move_word_left(rng.below(2) == 0),
                3 => ed.move_word_right(rng.below(2) == 0),
                4 => ed.move_line_start(rng.below(2) == 0),
                5 => ed.move_line_end(rng.below(2) == 0),
                6 => ed.move_doc_start(false),
                _ => ed.move_doc_end(false),
            }
            assert_eq!(ed.source(), original, "moves must not change source");
            check_invariants(&ed, "moves");
        }
    }
}

#[test]
fn fuzz_typing_then_undo_all_restores() {
    for seed in 200..230u64 {
        let mut rng = Rng(seed | 1);
        let original = random_doc(&mut rng);
        let mut ed = Editor::new(&original);
        ed.sel = Selection::caret(ed.source().len());
        for _ in 0..30 {
            ed.insert_text(rng.pick(FRAGMENTS));
        }
        while ed.undo() {}
        assert_eq!(ed.source(), original, "typing then undo-all must restore byte-exact (seed {seed})");
    }
}

const RICH_FRAGMENTS: &[&str] = &[
    "a", "b", " ", "hello", "world", "\n", "**", "*", "`", "~~", "[", "]", "(", ")",
    "# ", "- ", "1. ", "> ", "```", "|", "- [ ] ", "text ", "é", "👨‍👩‍👧", "x",
    "](https://x)", "![a](b.png)", "[^f]", ":", "|---|", "---", "===",
    "中", "文", "日本語", "👋🏻", "à",
];

#[test]
fn fuzz_extended_rich_fragments_many_seeds() {
    for seed in 1..200u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let n = 1 + rng.below(14);
        let mut doc = String::new();
        for _ in 0..n {
            doc.push_str(rng.pick(RICH_FRAGMENTS));
        }
        let mut ed = Editor::new(&doc);
        ed.sel = Selection::caret(ed.source().len() / 2);
        let original = ed.source();
        for _ in 0..80 {
            let len = ed.source().len();
            let caret = if len == 0 { 0 } else { rng.below(len + 1) };
            let mut c = caret;
            let s = ed.source();
            while c > 0 && !s.is_char_boundary(c) {
                c -= 1;
            }
            ed.sel = Selection::caret(c);
            match rng.below(14) {
                0 => ed.insert_text(rng.pick(RICH_FRAGMENTS)),
                1 => ed.backspace(),
                2 => ed.delete_forward(),
                3 => ed.newline(),
                4 => ed.move_left(rng.below(2) == 0),
                5 => ed.move_right(rng.below(2) == 0),
                6 => ed.toggle_strong(),
                7 => ed.toggle_emphasis(),
                8 => ed.set_heading(1 + rng.below(6) as u8),
                9 => ed.toggle_quote(),
                10 => ed.toggle_bullet_list(),
                11 => ed.hard_break(),
                12 => ed.indent(rng.below(2) == 0),
                _ => {
                    let f = rng.below(2) == 0;
                    ed.move_word_left(f);
                    ed.move_word_right(f);
                }
            }
            check_invariants(&ed, "rich fuzz");
        }
        let final_src = ed.source();
        while ed.undo() {}
        assert_eq!(ed.source(), original, "seed {seed} undo-all");
        while ed.redo() {}
        assert_eq!(ed.source(), final_src, "seed {seed} redo-all");
    }
}

/// Random SELECTIONS over multibyte-heavy docs, then inline toggles / deletes:
/// regression for the mid-char slice panic (toggle next to CJK) — offsets must
/// stay char-boundary-safe and undo must restore byte-exactly.
#[test]
fn fuzz_random_selections_multibyte() {
    for seed in 1..120u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let mut doc = String::new();
        for _ in 0..(1 + rng.below(14)) {
            doc.push_str(rng.pick(RICH_FRAGMENTS));
        }
        doc.push_str("中文 日本語 émoji 👋🏻 tail");
        let original = doc.clone();
        let mut ed = Editor::new(&doc);
        for _ in 0..60 {
            let len = ed.source().len();
            let snap = |mut o: usize| -> usize {
                let s = ed.source();
                while o > 0 && !s.is_char_boundary(o) {
                    o -= 1;
                }
                o.min(len)
            };
            let a = snap(rng.below(len + 1));
            let b = snap(rng.below(len + 1));
            ed.sel = Selection::range(a, b);
            match rng.below(9) {
                0 => ed.toggle_strong(),
                1 => ed.toggle_emphasis(),
                2 => ed.toggle_strikethrough(),
                3 => ed.toggle_inline_code(),
                4 => ed.toggle_link("https://x"),
                5 => ed.backspace(),
                6 => ed.delete_forward(),
                7 => ed.insert_text(rng.pick(RICH_FRAGMENTS)),
                _ => {
                    ed.move_line(rng.below(2) == 0);
                }
            }
            check_invariants(&ed, "selection fuzz");
        }
        let final_src = ed.source();
        while ed.undo() {}
        assert_eq!(ed.source(), original, "seed {seed} undo-all");
        while ed.redo() {}
        assert_eq!(ed.source(), final_src, "seed {seed} redo-all");
    }
}
