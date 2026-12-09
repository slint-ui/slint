//! zz_fuzz_hunt.rs — adversarial fuzz hunt over the core editing ops.
//!
//! For each of 2000 seeds: build a nasty document (nested lists, tables,
//! fences, html blocks, footnotes, images/links, CJK, emoji ZWJ sequences,
//! combining chars, pipes, backslashes, CR/LF mixes, setext underlines),
//! then apply a random sequence of Editor ops with a random selection
//! (reversed anchor/head and offset == len included, always snapped to char
//! boundaries). After EVERY op assert invariants: selection in bounds and on
//! char boundaries, and a fresh re-parse whose blocks partition the source
//! contiguously. At the end of each seed: undo-all must restore the original
//! byte-exactly and redo-all must restore the final byte-exactly.
//!
//! Each op is preceded by an `eprintln!` of `seed / op index / op name` so a
//! panic can be minimized directly from the `--nocapture` output. Panics are
//! caught per-seed so one run reports every failing seed.
//!
//! Run with ZZ_MIN=1 to execute `zz_minimize` instead, which reproduces and
//! delta-minimizes the classes of failures found by the fuzz run.

use slint_markdown_core::doc::Selection;
use slint_markdown_core::model::ColumnAlign;
use slint_markdown_core::parse::parse;
use slint_markdown_core::Editor;

// ---------------------------------------------------------------------------
// Deterministic PRNG (xorshift64*)
// ---------------------------------------------------------------------------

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

/// Snap an arbitrary offset to <= len and a char boundary.
fn snap(s: &str, o: usize) -> usize {
    let mut o = o.min(s.len());
    while o > 0 && !s.is_char_boundary(o) {
        o -= 1;
    }
    o
}

// ---------------------------------------------------------------------------
// Nasty documents
// ---------------------------------------------------------------------------

const NASTY_DOCS: &[&str] = &[
    // kitchen sink
    "# Title\n\nSome **bold** and *em* and ~~strike~~ text with [a link](https://example.com) and ![img](x.png) plus `code`.\n\n- item one\n  - nested\n    - deeper\n      - [ ] task open\n- item two\n\n1. first\n2. second\n   1. sub\n   2) sub2\n\n> quote\n> more quote\n> > nested quote\n\n```rust\nfn main() { let x = 1 | 2; }\n```\n\n| col A | col B | col C |\n|:------|-------:|--------:|\n| a \\| b | 中文 | 👨‍👩‍👧‍👦 |\n| 1 | 2 | 3 |\n\n<div class=\"x\">\n  <p>html &amp; block</p>\n</div>\n\nFootnote ref[^note] here and [^other].\n\n[^note]: the definition with `code` and **bold**\n[^other]: second def\n  continued line\n\nSetext title\n============\n\nSubtitle\n--------\n\nCJK: 中文测试 日本語 テスト 한국어\nEmoji: 👋🏻 👨‍👩‍👧‍👦 🏳️‍🌈 flag 🇯🇵\nCombining: é ä̏ ñ x̣\nPipes: a | b \\| c | d\nBackslash: C:\\Users\\test\\ file.rs \\\\\nCR/LF: line1\r\nline2\rline3\nline4\n\n---\n\n***\n\nText with <html> inline and <!-- comment -->.\n\n| broken | table\n| no delimiter row\n\n- [x] done task\n- [ ] todo\n\n    indented code block\n\n```python with pipe | inside\ncode | more\n```\n",
    // table-heavy
    "| a | b | c | d |\n|---|:-:|--:|---|\n| | | | |\n| \\| | x | \\|\\| | |\n| 中文 | 👨‍👩‍👧‍👦 | é | a|b |\n|---|---|\n| short | row |\n|a|b|c|d|e|f|\n\npara after table\n",
    // nested lists / quotes / tasks, mixed markers
    "- a\n* b\n+ c\n  1. one\n  2. two\n     - [ ] t1\n     - [x] t2\n       - deep\n> q1\n  > q2\n  - list in quote\n    - [ ] task in quote in list\n- last\n",
    // fences
    "```rust\nfn f() {}\n```\n\n~~~\ntilde fence | with pipe\n~~~\n\n```\nunclosed fence with | pipes\n| a | b |\n\n    indented code\n    more\n\nafter\n",
    // html blocks
    "<div class=\"a > b\">\n<span>x</span>\n</div>\n\n<p>para html</p>\n\n<!-- comment\nmultiline -->\n\ntext <br> inline\n",
    // footnotes
    "Ref[^a] and [^b] and [^a] again.\n\n# Heading with [^c] ref\n\n[^a]: def a\n[^b]: def b with [link](url) and ![i](j)\n[^c]: def c\n    nested para\n\n[^unused]: no ref\n",
    // setext + thematic breaks + CR/LF
    "Title\n=====\n\nSub\n-----\n\n---\n***\n___\n\r\nwindows\r\nlines\r\nmix\rline\n\ntext\r\nmore\r\n",
    // links / images
    "[inline](https://x) [ref][r] <https://auto.link> bare https://example.com\n\n![alt](img.png) ![ref img][ri] ![nasty | alt](u\\|rl \"title\")\n\n[r]: https://ref.example \"title\"\n[ri]: img2.png\n\n[](empty) [t]() ![a]()\n\n[a][b][c] chained\n\n[b]: /b\n[c]: /c\n",
    // CJK / emoji / combining dense with markers
    "**中文** emphasis *日本語* ~~テスト~~ `代码` [链接](https://例子.测试)\n👨‍👩‍👧‍👦 family 👋🏻 wave 🏳️‍🌈 flag\né combining ä ñ inside **bold é**\n中文|管道|测试 \\| escaped\n# 标题\n- 项目 中文\n  - [ ] 任务\n",
    // minimal / degenerate
    "",
    "\n",
    "\r\n",
    "a",
    "|",
    "```",
    "#",
    "- ",
    "|a|\n|-|\n",
    "x\r",
];

/// Fragments used both to compose random docs and as `insert_text` payloads.
const FRAGMENTS: &[&str] = &[
    "a", "b", " ", "\t", "\n", "\r\n", "\r", "  \n", "\\\n", "hello", "world",
    "|", "\\|", "\\\\", "**", "*", "~~", "`", "``", "[", "]", "(", ")", "![", "](",
    "](url)", "](<a b>)", "[^x]", "[^x]:", "# ", "## ", "###### ", "####### ",
    "- ", "+ ", "* ", "1. ", "2) ", "- [ ] ", "- [x] ", "> ", ">> ", "```",
    "```rust\n", "~~~", "---", "***", "___", "===", "|---|", "|---|---|",
    ":---:", ":---", "---:", "| a | b |", "<div>", "</div>", "<!-- c -->",
    "<br>", "&amp;", "中", "文", "日本語", "한국어", "é", "e\u{301}", "a\u{308}",
    "n\u{303}", "x\u{323}", "👨‍👩‍👧‍👦", "👋🏻", "🏳️‍🌈", "🇯🇵", "https://x",
    "<https://auto>", "![a](b)", "[t](u)", "\u{0}",
];

const URLS: &[&str] = &[
    "https://example.com", "", "x", "a b(c)", "|", "中文", "https://x/?q=|&r=1",
    "javascript:alert(1)", "\\", "u\\|rl", "<a b>", "data:text/plain,hi",
];
const ALTS: &[&str] = &["alt", "", "a|b", "中", "👨‍👩‍👧‍👦", "[x]", "`c`", "a\\|b"];
const LANGS: &[&str] = &["", "rust", "|", "```", "a b", "中", "\\", "x)y"];

fn random_doc(rng: &mut Rng) -> String {
    let mut s = String::new();
    if rng.below(10) < 5 {
        s.push_str(rng.pick(NASTY_DOCS));
        if rng.below(2) == 0 && !s.is_empty() {
            let cut = snap(&s, rng.below(s.len() + 1));
            s.truncate(cut);
        }
    } else {
        let n = 1 + rng.below(18);
        for _ in 0..n {
            s.push_str(rng.pick(FRAGMENTS));
        }
    }
    if rng.below(4) == 0 {
        for _ in 0..(1 + rng.below(6)) {
            s.push_str(rng.pick(FRAGMENTS));
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Invariants
// ---------------------------------------------------------------------------

/// Do the parsed blocks partition the source contiguously (sorted as a set)?
fn parse_contiguous(src: &str) -> bool {
    let parsed = parse(src);
    let mut ranges: Vec<_> = parsed.blocks.iter().map(|b| b.range.clone()).collect();
    ranges.sort_by_key(|r| r.start);
    let mut covered = 0usize;
    for r in &ranges {
        if r.start != covered || r.end > src.len() {
            return false;
        }
        covered = r.end;
    }
    covered == src.len()
}

/// Are the blocks in vector (source) order?
fn parse_in_order(src: &str) -> bool {
    let parsed = parse(src);
    let mut covered = 0usize;
    for b in &parsed.blocks {
        if b.range.start != covered {
            return false;
        }
        covered = b.range.end;
    }
    covered == src.len()
}

fn check_invariants(ed: &Editor, seed: u64, i: usize, name: &str) {
    let src = ed.source();
    assert_eq!(src, ed.ctx.src, "ctx desync: seed {seed} op {i} {name}");
    let len = src.len();
    for (which, off) in [("anchor", ed.sel.anchor), ("head", ed.sel.head)] {
        assert!(
            off <= len,
            "sel.{which}={off} > len={len}: seed {seed} op {i} {name} src={src:?}"
        );
        assert!(
            src.is_char_boundary(off),
            "sel.{which}={off} not a char boundary: seed {seed} op {i} {name} src={src:?}"
        );
    }
    // re-parse: as a set, blocks must partition the source contiguously
    let parsed = parse(&src);
    let has_fn_def = parsed
        .blocks
        .iter()
        .any(|b| matches!(b.kind, slint_markdown_core::model::BlockKind::FootnoteDef { .. }));
    let mut covered = 0usize;
    let mut sorted: Vec<_> = parsed.blocks.iter().map(|b| b.range.clone()).collect();
    sorted.sort_by_key(|r| r.start);
    for (bi, r) in sorted.iter().enumerate() {
        assert_eq!(
            r.start, covered,
            "sorted block {bi} not contiguous (start {} expected {covered}): seed {seed} op {i} {name} src={src:?}",
            r.start
        );
        assert!(r.end <= len, "block {bi} out of bounds: seed {seed} op {i} {name}");
        covered = r.end;
    }
    assert_eq!(
        covered, len,
        "blocks cover {covered} of {len} bytes: seed {seed} op {i} {name} src={src:?}"
    );
    // in vector order, blocks must be in source order — except that parse()
    // intentionally moves FootnoteDef blocks to the end (render-at-end)
    if !has_fn_def {
        let mut covered = 0usize;
        for (bi, b) in parsed.blocks.iter().enumerate() {
            assert_eq!(
                b.range.start, covered,
                "block {bi} not contiguous in vector order (start {} expected {covered}): seed {seed} op {i} {name} src={src:?}",
                b.range.start
            );
            covered = b.range.end;
        }
        assert_eq!(covered, len, "blocks don't cover source in vector order: seed {seed} op {i} {name}");
    }
}

// ---------------------------------------------------------------------------
// Op table
// ---------------------------------------------------------------------------

const N_OPS: usize = 44;

fn op_desc(op: usize, p1: u64, p2: u64) -> String {
    let fl = FRAGMENTS.len() as u64;
    let ul = URLS.len() as u64;
    let al = ALTS.len() as u64;
    let ll = LANGS.len() as u64;
    match op {
        0 => format!("insert_text({:?})", FRAGMENTS[(p1 % fl) as usize]),
        1 => "backspace".into(),
        2 => "delete_forward".into(),
        3 => "newline".into(),
        4 => "hard_break".into(),
        5 => "toggle_strong".into(),
        6 => "toggle_emphasis".into(),
        7 => "toggle_strikethrough".into(),
        8 => "toggle_inline_code".into(),
        9 => format!("toggle_link({:?})", URLS[(p1 % ul) as usize]),
        10 => "toggle_image".into(),
        11 => format!("set_heading({})", p1 % 7),
        12 => "cycle_heading".into(),
        13 => "toggle_bullet_list".into(),
        14 => "toggle_ordered_list".into(),
        15 => "toggle_task_list".into(),
        16 => "toggle_quote".into(),
        17 => format!("indent(outdent={})", p1 % 2 == 0),
        18 => format!("move_line(up={})", p1 % 2 == 0),
        19 => "duplicate_line".into(),
        20 => "delete_line".into(),
        21 => "table_add_row".into(),
        22 => "table_add_column".into(),
        23 => "table_remove_row".into(),
        24 => "table_remove_column".into(),
        25 => format!("table_set_align({:?})", ["Left", "Center", "Right", "None"][(p1 % 4) as usize]),
        26 => "insert_rule".into(),
        27 => format!("insert_code_fence({:?})", LANGS[(p1 % ll) as usize]),
        28 => format!("insert_table({},{})", p1 % 5, p2 % 5),
        29 => "toggle_task_check".into(),
        30 => "undo".into(),
        31 => "redo".into(),
        32 => format!("move_left(select={})", p1 % 2 == 0),
        33 => format!("move_right(select={})", p1 % 2 == 0),
        34 => format!("move_word_left(select={})", p1 % 2 == 0),
        35 => format!("move_word_right(select={})", p1 % 2 == 0),
        36 => format!("move_line_{}(select={})", if p1 % 2 == 0 { "start" } else { "end" }, p2 % 2 == 0),
        37 => format!("move_doc_{}(select={})", if p1 % 2 == 0 { "start" } else { "end" }, p2 % 2 == 0),
        38 => "select_word".into(),
        39 => "select_line".into(),
        40 => "select_all".into(),
        41 => format!("insert_image({:?},{:?})", ALTS[(p1 % al) as usize], URLS[(p2 % ul) as usize]),
        42 => "table_enter".into(),
        43 => format!("table_tab(back={})", p1 % 2 == 0),
        _ => unreachable!(),
    }
}

/// One recorded op, so a failing seed can be replayed and minimized exactly.
#[derive(Clone, Debug)]
struct RecordedOp {
    op: usize,
    p1: u64,
    p2: u64,
    a: usize,
    h: usize,
    caret: bool,
}

impl RecordedOp {
    fn desc(&self) -> String {
        op_desc(self.op, self.p1, self.p2)
    }
}

fn apply_recorded(ed: &mut Editor, rop: &RecordedOp) {
    let fl = FRAGMENTS.len() as u64;
    let ul = URLS.len() as u64;
    let al = ALTS.len() as u64;
    let ll = LANGS.len() as u64;
    let op = rop.op;
    let p1 = rop.p1;
    let p2 = rop.p2;
    match op {
        0 => { let f = FRAGMENTS[(p1 % fl) as usize]; ed.insert_text(f); }
        1 => ed.backspace(),
        2 => ed.delete_forward(),
        3 => ed.newline(),
        4 => ed.hard_break(),
        5 => ed.toggle_strong(),
        6 => ed.toggle_emphasis(),
        7 => ed.toggle_strikethrough(),
        8 => ed.toggle_inline_code(),
        9 => { let u = URLS[(p1 % ul) as usize]; ed.toggle_link(u); }
        10 => ed.toggle_image(),
        11 => ed.set_heading((p1 % 7) as u8),
        12 => ed.cycle_heading(),
        13 => ed.toggle_bullet_list(),
        14 => ed.toggle_ordered_list(),
        15 => ed.toggle_task_list(),
        16 => ed.toggle_quote(),
        17 => ed.indent(p1 % 2 == 0),
        18 => ed.move_line(p1 % 2 == 0),
        19 => ed.duplicate_line(),
        20 => ed.delete_line(),
        21 => ed.table_add_row(),
        22 => ed.table_add_column(),
        23 => ed.table_remove_row(),
        24 => ed.table_remove_column(),
        25 => {
            let a = [ColumnAlign::Left, ColumnAlign::Center, ColumnAlign::Right, ColumnAlign::None][(p1 % 4) as usize];
            ed.table_set_align(a);
        }
        26 => ed.insert_rule(),
        27 => { let l = LANGS[(p1 % ll) as usize]; ed.insert_code_fence(l); }
        28 => { let rows = (p1 % 5) as usize; let cols = (p2 % 5) as usize; ed.insert_table(rows, cols); }
        29 => ed.toggle_task_check(),
        30 => { ed.undo(); }
        31 => { ed.redo(); }
        32 => ed.move_left(p1 % 2 == 0),
        33 => ed.move_right(p1 % 2 == 0),
        34 => ed.move_word_left(p1 % 2 == 0),
        35 => ed.move_word_right(p1 % 2 == 0),
        36 => { if p1 % 2 == 0 { ed.move_line_start(p2 % 2 == 0) } else { ed.move_line_end(p2 % 2 == 0) } }
        37 => { if p1 % 2 == 0 { ed.move_doc_start(p2 % 2 == 0) } else { ed.move_doc_end(p2 % 2 == 0) } }
        38 => ed.select_word(),
        39 => ed.select_line(),
        40 => ed.select_all(),
        41 => { let a = ALTS[(p1 % al) as usize]; let u = URLS[(p2 % ul) as usize]; ed.insert_image(a, u); }
        42 => ed.table_enter(),
        43 => ed.table_tab(p1 % 2 == 0),
        _ => unreachable!(),
    }
}

fn run_seed(seed: u64, trace: &mut Vec<String>, ops: &mut Vec<RecordedOp>) {
    let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let doc = random_doc(&mut rng);
    let mut ed = Editor::new(&doc);
    // Editor::new normalizes CRLF/lone-CR to LF; the undo-all invariant is
    // against the normalized document the editor actually holds
    let original = ed.source();
    let n_ops = 30 + rng.below(30);
    for i in 0..n_ops {
        // arbitrary selection, snapped to char boundaries; anchor/head may be
        // reversed, and either may be == len
        let src = ed.source();
        let len = src.len();
        let a = snap(&src, rng.below(len + 1));
        let h = snap(&src, rng.below(len + 1));
        let caret = rng.below(4) == 0;
        ed.sel = if caret {
            Selection::caret(h)
        } else {
            Selection::range(a, h)
        };
        let op = rng.below(N_OPS);
        let p1 = rng.next();
        let p2 = rng.next();
        let desc = op_desc(op, p1, p2);
        ops.push(RecordedOp { op, p1, p2, a, h, caret });
        let line = format!(
            "seed {seed} op {i}/{n_ops} {desc} sel={}..{} (len {len})",
            ed.sel.anchor, ed.sel.head
        );
        trace.push(line.clone());
        eprintln!("{line}");
        let rop = ops.last().unwrap().clone();
        apply_recorded(&mut ed, &rop);
        check_invariants(&ed, seed, i, &desc);
    }
    // end of seed: undo/redo ops mid-sequence can leave transactions on the
    // redo stack, so first redo everything (final = newest state ever), then
    // undo-all must restore the original byte-exact and redo-all the final
    while ed.redo() {}
    check_invariants(&ed, seed, n_ops, "redo-drain");
    let final_src = ed.source();
    while ed.undo() {}
    check_invariants(&ed, seed, n_ops + 1, "undo-all");
    assert_eq!(
        ed.source(),
        original,
        "undo-all must restore the original byte-exact (seed {seed}, original={original:?})"
    );
    while ed.redo() {}
    check_invariants(&ed, seed, n_ops + 2, "redo-all");
    assert_eq!(
        ed.source(),
        final_src,
        "redo-all must restore the final byte-exact (seed {seed}, final={final_src:?})"
    );
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

fn payload_str(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

#[test]
fn zz_fuzz_hunt_2000_seeds() {
    if std::env::var("ZZ_MIN").is_ok() {
        return; // zz_minimize runs instead
    }
    let total = 2000u64;
    let mut failures: Vec<String> = Vec::new();
    for seed in 1..=total {
        let mut trace: Vec<String> = Vec::new();
        let mut ops: Vec<RecordedOp> = Vec::new();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_seed(seed, &mut trace, &mut ops)
        }));
        if let Err(payload) = r {
            let msg = payload_str(payload);
            let mut report = format!("FUZZ FAILURE seed {seed}: {msg}\n--- trace tail ---\n");
            for l in trace.iter().rev().take(15).rev() {
                report.push_str(l);
                report.push('\n');
            }
            eprintln!("{report}");
            failures.push(report);
        }
    }
    if failures.is_empty() {
        eprintln!("zz_fuzz_hunt: CLEAN over {total} seeds");
    }
    assert!(
        failures.is_empty(),
        "{} / {total} seeds failed:\n{}",
        failures.len(),
        failures.concat()
    );
}

// ---------------------------------------------------------------------------
// Minimizer (only runs with ZZ_MIN=1 in the environment)
// ---------------------------------------------------------------------------

/// Replay `ops` on `doc`; return which end-of-seed invariant fails.
fn replay_fail(doc: &str, ops: &[RecordedOp]) -> Option<&'static str> {
    let doc = doc.to_string();
    let ops = ops.to_vec();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut ed = Editor::new(&doc);
        for rop in &ops {
            let src = ed.source();
            ed.sel = if rop.caret {
                Selection::caret(snap(&src, rop.h))
            } else {
                Selection::range(snap(&src, rop.a), snap(&src, rop.h))
            };
            apply_recorded(&mut ed, rop);
        }
        while ed.redo() {}
        let final_src = ed.source();
        while ed.undo() {}
        if ed.source() != doc {
            return Some("undo-all");
        }
        while ed.redo() {}
        if ed.source() != final_src {
            return Some("redo-all");
        }
        None
    }));
    r.ok().flatten()
}

/// ddmin-style char removal on a string while `fails` keeps holding.
fn delta_debug(mut s: String, fails: &dyn Fn(&str) -> bool) -> String {
    assert!(fails(&s));
    let mut n = 2usize;
    loop {
        let chunk = (s.len() + n - 1) / n;
        if chunk < 1 {
            break;
        }
        let mut changed = false;
        let mut i = 0;
        while i < s.len() {
            let end = snap(&s, i + chunk);
            if end > i {
                let cand = format!("{}{}", &s[..i], &s[end..]);
                if fails(&cand) {
                    s = cand;
                    changed = true;
                    continue; // retry at same i
                }
            }
            i = snap(&s, end.max(i + 1));
        }
        if chunk == 1 {
            break;
        }
        if changed {
            n = 2;
        } else {
            n = n.saturating_mul(2).max(2);
            if n > s.len() {
                break;
            }
        }
    }
    s
}

#[test]
fn zz_minimize() {
    if std::env::var("ZZ_MIN").is_err() {
        return;
    }

    // ---- Class A: hard panic inside a core op (ragged table + add_column) ----
    {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let off = doc.find('3').unwrap();
        let mut ed = Editor::new(doc);
        ed.sel = Selection::caret(off);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ed.table_add_column()));
        match r {
            Err(p) => eprintln!("MIN A: doc={doc:?} caret={off} table_add_column => PANIC: {}", payload_str(p)),
            Ok(()) => eprintln!("MIN A: no panic (src={:?})", ed.source()),
        }
    }

    // ---- Collect failures by replaying seeds ----
    let mut parse_fail_srcs: Vec<String> = Vec::new(); // real gaps (sorted partition broken)
    let mut order_fail_srcs: Vec<String> = Vec::new(); // vector order broken only
    let mut redo_cases: Vec<(u64, String, Vec<RecordedOp>)> = Vec::new();
    let mut panic_seeds: Vec<(u64, String)> = Vec::new();
    for seed in 1..2000u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let doc = random_doc(&mut rng);
        if !parse_contiguous(&doc) {
            parse_fail_srcs.push(doc.clone());
        } else if !parse_in_order(&doc) {
            order_fail_srcs.push(doc.clone());
        }
        let mut ed = Editor::new(&doc);
        let n_ops = 30 + rng.below(30);
        let mut ops: Vec<RecordedOp> = Vec::new();
        let mut panicked: Option<String> = None;
        for _i in 0..n_ops {
            let src = ed.source();
            let len = src.len();
            let a = snap(&src, rng.below(len + 1));
            let h = snap(&src, rng.below(len + 1));
            let caret = rng.below(4) == 0;
            ed.sel = if caret {
                Selection::caret(h)
            } else {
                Selection::range(a, h)
            };
            let op = rng.below(N_OPS);
            let p1 = rng.next();
            let p2 = rng.next();
            ops.push(RecordedOp { op, p1, p2, a, h, caret });
            let rop = ops.last().unwrap().clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                apply_recorded(&mut ed, &rop)
            }));
            if let Err(p) = r {
                panicked = Some(payload_str(p));
                break;
            }
            let cur = ed.source();
            if !parse_contiguous(&cur) {
                parse_fail_srcs.push(cur);
            } else if !parse_in_order(&cur) {
                order_fail_srcs.push(cur);
            }
        }
        if let Some(m) = panicked {
            panic_seeds.push((seed, m));
            continue;
        }
        if replay_fail(&doc, &ops).is_some() {
            redo_cases.push((seed, doc, ops));
        }
        if seed >= 600 && parse_fail_srcs.len() >= 3 && redo_cases.len() >= 3 && panic_seeds.len() >= 3 {
            break;
        }
    }

    // ---- Class B: parse() block partition ----
    for cand in [
        "[^x]:<\r#",
        "# a\r# b\n",
        "a\rb\n",
        "a\r#b\n",
        "- a\r- b\n",
        "a\r\nb\r\nc\n",
        "x\r",
        "para\r\n# h\r\n",
        "[^x]: y\r\npara\n",
    ] {
        eprintln!(
            "MIN B probe {cand:?}: sorted_partition={} vector_order={}",
            parse_contiguous(cand),
            parse_in_order(cand)
        );
        if !parse_contiguous(cand) || !parse_in_order(cand) {
            for b in &parse(cand).blocks {
                eprintln!("    block {:?} range {:?}", b.kind, b.range);
            }
        }
    }
    eprintln!(
        "MIN B: {} real-gap sources, {} order-only sources collected",
        parse_fail_srcs.len(),
        order_fail_srcs.len()
    );
    let mut minimal: Vec<String> = Vec::new();
    for src in parse_fail_srcs.iter().chain(order_fail_srcs.iter()) {
        let m = delta_debug(src.clone(), &|x| !parse_contiguous(x) || !parse_in_order(x));
        if !minimal.contains(&m) {
            minimal.push(m.clone());
            let kind = if parse_contiguous(&m) { "order-only" } else { "GAP" };
            eprintln!("MIN B[{kind}] minimal non-partitioning doc ({} bytes): {m:?}", m.len());
            for b in &parse(&m).blocks {
                eprintln!("    block {:?} range {:?}", b.kind, b.range);
            }
        }
        if minimal.len() >= 6 {
            break;
        }
    }

    // ---- Class C: undo-all / redo-all not byte-exact ----
    eprintln!("MIN C: {} undo/redo failure seeds collected", redo_cases.len());
    redo_cases.sort_by_key(|(_, _, ops)| ops.len());
    for (seed, doc, ops) in redo_cases.iter().take(3) {
        // greedy op removal
        let mut ops = ops.clone();
        let mut i = 0;
        while i < ops.len() {
            let mut cand = ops.clone();
            cand.remove(i);
            if replay_fail(doc, &cand).is_some() {
                ops = cand;
            } else {
                i += 1;
            }
        }
        // shrink the doc (line removal then ddmin)
        let mut d = doc.clone();
        loop {
            let lines: Vec<&str> = d.split_inclusive('\n').collect();
            let mut changed = false;
            for k in 0..lines.len() {
                let mut cand = lines[..k].concat();
                cand.push_str(&lines[k + 1..].concat());
                if replay_fail(&cand, &ops).is_some() {
                    d = cand;
                    changed = true;
                    break;
                }
            }
            if !changed {
                break;
            }
        }
        let d = delta_debug(d, &|x| replay_fail(x, &ops).is_some());
        eprintln!("MIN C seed {seed}: minimal doc = {d:?}");
        eprintln!("MIN C seed {seed}: minimal op list ({} ops):", ops.len());
        for (k, rop) in ops.iter().enumerate() {
            eprintln!("  op {k}: {} sel={}..{} caret={}", rop.desc(), rop.a, rop.h, rop.caret);
        }
        // dump the undo stack + results for root-causing
        let mut ed = Editor::new(&d);
        for rop in &ops {
            let src = ed.source();
            ed.sel = if rop.caret {
                Selection::caret(snap(&src, rop.h))
            } else {
                Selection::range(snap(&src, rop.a), snap(&src, rop.h))
            };
            apply_recorded(&mut ed, rop);
        }
        let final_src = ed.source();
        while ed.redo() {}
        let newest = ed.source();
        eprintln!("MIN C seed {seed}: final = {final_src:?}  newest(after redo-drain) = {newest:?}");
        eprintln!("MIN C seed {seed}: undo stack:\n{}", ed.undo_stack.debug_dump());
        while ed.undo() {}
        let undone = ed.source();
        while ed.redo() {}
        let redone = ed.source();
        eprintln!("MIN C seed {seed}: undo-all = {undone:?} (match={})", undone == d);
        eprintln!("MIN C seed {seed}: redo-all = {redone:?} (match={})", redone == newest);
    }

    eprintln!("MIN panic seeds: {:?}", panic_seeds.iter().take(6).collect::<Vec<_>>());
    eprintln!("zz_minimize done");
}
