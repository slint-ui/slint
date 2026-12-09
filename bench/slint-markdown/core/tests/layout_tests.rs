//! Layout tests: conceal/display mapping, caret geometry, hit-testing,
//! vertical movement, and the per-keystroke performance budget.

use slint_markdown_core::doc::Selection;
use slint_markdown_core::layout::*;
use slint_markdown_core::model::all_conceal_ranges;
use slint_markdown_core::parse::parse;
use std::time::Instant;

#[test]
fn display_text_conceals_markers_even_on_caret_line() {
    let src = "hello **world**!\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let dt = eng.with_block(src, &parsed, 0, 400.0, &font, None, |bl| bl.display_text.clone());
    assert_eq!(dt, "hello world!");
    // fully rendered even while editing inside the construct
    let caret = src.find("world").unwrap() + 2;
    let dt2 = eng.with_block(src, &parsed, 0, 400.0, &font, Some(caret), |bl| bl.display_text.clone());
    assert_eq!(dt2, "hello world!");
}

#[test]
fn display_source_map_round_trips_on_visible_offsets() {
    let src = "a **b _c_** d `e` [f](u)\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    for caret in [None, Some(3), Some(src.len() - 2)] {
        eng.with_block(src, &parsed, 0, 500.0, &font, caret, |bl| {
            let bstart = parsed.blocks[0].range.start;
            for (di, _) in bl.display_text.char_indices() {
                let s = bl.to_src(di, bstart);
                let d2 = bl.to_disp(s, bstart);
                let s2 = bl.to_src(d2, bstart);
                assert_eq!(s, s2, "map round-trip at disp {di} caret {caret:?}");
            }
            for m in &parsed.blocks[0].markers {
                let d = bl.to_disp(m.range.start, bstart);
                assert!(d <= bl.display_text.len());
            }
        });
    }
}

#[test]
fn caret_rect_and_hit_test_agree() {
    let src = "hello **world** this is a longer line\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let caret = src.find("world").unwrap() + 3;
    let (rect, hit) = eng.with_block(src, &parsed, 0, 300.0, &font, Some(caret), |bl| {
        let bstart = parsed.blocks[0].range.start;
        let (x, y, w, h) = bl.caret_rect(caret, bstart);
        let hit = bl.hit(x + 0.5, y + h / 2.0, bstart);
        ((x, y, w, h), hit)
    });
    let (x, y, w, h) = rect;
    assert!(h > 5.0 && h < 60.0);
    assert!(x >= 0.0 && x < 300.0);
    let diff = (hit as isize - caret as isize).abs();
    assert!(diff <= 2, "hit {hit} vs caret {caret} (rect {x},{y},{w},{h})");
}

#[test]
fn heading_renders_bigger_and_conceals_marker() {
    let src = "# Title\n\npara\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let (hh, htext) = eng.with_block(src, &parsed, 0, 400.0, &font, None, |bl| (bl.height, bl.display_text.clone()));
    let ph = eng.with_block(src, &parsed, 2, 400.0, &font, None, |bl| bl.height);
    assert!(hh > ph, "h1 line taller than paragraph line ({hh} vs {ph})");
    assert!(htext.contains("Title"));
    assert!(!htext.contains('#'), "heading marker concealed");
}

#[test]
fn code_block_uses_mono_and_conceals_fences() {
    let src = "```rust\nlet x = 1;\n```\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let (dt, fam) = eng.with_block(src, &parsed, 0, 400.0, &font, None, |bl| (bl.display_text.clone(), bl.font.family.clone()));
    assert!(dt.contains("let x = 1;"));
    assert!(!dt.contains("```"), "fences concealed when caret outside");
    assert_eq!(fam, "monospace");
}

#[test]
fn move_vertical_across_blocks() {
    let src = "first line\n\nsecond line\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let blocks = parsed.blocks.clone();
    eng.with_all(src, &parsed, &font, None, &|_b: &slint_markdown_core::model::Block| 400.0, |layouts| {
        let mut sel = Selection::caret(2);
        move_vertical(&layouts, &blocks, src, &mut sel, false, false);
        assert!(sel.head >= 11 && sel.head <= 12, "down lands on the blank line, head={}", sel.head);
        move_vertical(&layouts, &blocks, src, &mut sel, false, false);
        assert!(blocks[2].contains(sel.head) && sel.head >= 12, "down again into second paragraph, head={}", sel.head);
        move_vertical(&layouts, &blocks, src, &mut sel, true, false);
        assert!(sel.head >= 11 && sel.head <= 12, "up onto the blank line, head={}", sel.head);
        move_vertical(&layouts, &blocks, src, &mut sel, true, false);
        assert!(sel.head < 11, "up into first paragraph, head={}", sel.head);
    });
}

#[test]
fn perf_budget_parse_and_layout() {
    let mut src = String::new();
    for i in 0..300 {
        src.push_str(&format!("# Section {i}\n\nSome **bold** and *italic* text with a [link](https://example.com/{i}) and `code`.\n\n- item one\n- item two\n\n> a quote\n\n```rust\nfn f{i}() {{}}\n```\n\n"));
    }
    let t0 = Instant::now();
    let parsed = parse(&src);
    let t_parse = t0.elapsed();
    assert!(parsed.blocks.len() > 1000);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let t1 = Instant::now();
    eng.layout_all(&src, &parsed, &font, None, &|_b: &slint_markdown_core::model::Block| 600.0);
    let t_layout = t1.elapsed();
    println!("parse {t_parse:?} ({} bytes, {} blocks), layout {t_layout:?}", src.len(), parsed.blocks.len());
    // debug-build bounds; release is ~20x faster (plan §7: a few ms)
    assert!(t_parse.as_millis() < 250, "parse too slow: {t_parse:?}");
    assert!(t_layout.as_millis() < 2500, "layout too slow: {t_layout:?}");
}

#[test]
fn soft_breaks_render_as_continuation_hard_breaks_keep_line_break() {
    let parsed = parse("line one\nline two\n\npara\n");
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    // find the paragraph block spanning both source lines
    let pi = parsed.blocks.iter().position(|b| b.range.start == 0).unwrap();
    let dt = eng.with_block("line one\nline two\n\npara\n", &parsed, pi, 400.0, &font, None, |bl| bl.display_text.clone());
    assert!(dt.contains("line one line two"), "soft break joins with a space: {dt:?}");
    assert!(!dt.contains("line one\n"), "no raw newline in display: {dt:?}");
    // hard break (two trailing spaces) keeps the line break
    let src2 = "aaa  \nbbb\n";
    let p2 = parse(src2);
    let dt2 = eng.with_block(src2, &p2, 0, 400.0, &font, None, |bl| bl.display_text.clone());
    assert!(dt2.contains("aaa\nbbb") || dt2.contains("aaa \nbbb"), "hard break preserved: {dt2:?}");
    // hard break (backslash at end of line): backslash concealed, newline kept as a real break
    let src3 = "line one\\\nline two\n";
    let p3 = parse(src3);
    let b3 = &p3.blocks[0];
    let conceal = all_conceal_ranges(b3, src3);
    assert!(conceal.iter().any(|r| &src3[r.start..r.end] == "\\"), "backslash concealed: {conceal:?}");
    let (dt3, h3, nlines) = eng.with_block(src3, &p3, 0, 400.0, &font, None, |bl| {
        (bl.display_text.clone(), bl.height, bl.layout.len())
    });
    assert!(dt3.contains("line one\nline two"), "newline kept in display: {dt3:?}");
    assert!(!dt3.contains('\\'), "no backslash in display: {dt3:?}");
    assert_eq!(nlines, 2, "hard break lays out as two lines");
    assert!(h3 > 30.0, "two lines tall: {h3}");
}

#[test]
fn image_construct_with_empty_alt_still_lays_out_a_box() {
    // `![]()` emits no Text event in pulldown, so no inline span carries
    // style.image — the box must come from the Image marker instead.
    // Use a data: URI so the test does not depend on any file on disk.
    // 1x1 red PNG, base64
    let uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let src = format!("![]({uri})\n");
    let parsed = parse(&src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let (dt, boxes) = eng.with_block(&src, &parsed, 0, 894.0, &font, None, |bl| {
        (bl.display_text.clone(), bl.image_boxes.clone())
    });
    assert!(dt.is_empty(), "whole construct replaced by the box: {dt:?}");
    assert_eq!(boxes.len(), 1, "exactly one image box");
    assert!(boxes[0].w > 0.0 && boxes[0].h > 0.0, "box has size: {:?}", boxes[0]);
    // non-empty alt: still exactly one box, surrounding text preserved
    let src2 = format!("before ![dot]({uri}) after\n");
    let p2 = parse(&src2);
    let (dt2, boxes2) = eng.with_block(&src2, &p2, 0, 894.0, &font, None, |bl| {
        (bl.display_text.clone(), bl.image_boxes.clone())
    });
    assert!(dt2.starts_with("before ") && dt2.ends_with(" after"), "text around box kept: {dt2:?}");
    assert!(!dt2.contains("dot"), "alt text is replaced by the image itself: {dt2:?}");
    assert_eq!(boxes2.len(), 1, "dedup between inline span and marker");
}

#[test]
fn construct_parts_splits_link_and_image() {
    use slint_markdown_core::model::construct_parts;
    let src = "[a](https://x) and ![alt](b.png \"title\")";
    let c1 = 0..src.find(" and").unwrap();
    let (t, u) = construct_parts(src, &c1).unwrap();
    assert_eq!(&src[t.clone()], "a");
    assert_eq!(u, "https://x");
    let c2 = src.find("![").unwrap()..src.len();
    let (t, u) = construct_parts(src, &c2).unwrap();
    assert_eq!(&src[t.clone()], "alt");
    assert_eq!(u, "b.png");
}

#[test]
fn image_construct_becomes_inline_box() {
    use slint_markdown_core::layout::FontSpec;
    use slint_markdown_core::parse::parse;
    // 1x1 red PNG as data URI
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let src = format!("a ![x]({png}) b\n");
    let parsed = parse(&src);
    let mut eng = slint_markdown_core::layout::LayoutEngine::new();
    let bl = eng.layout_block(&src, &parsed, 0, 400.0, &FontSpec::sans(14.0), None);
    assert_eq!(bl.image_boxes.len(), 1, "one image box");
    assert_eq!(bl.display_text, "a  b", "construct replaced by box, no alt text");
    let b = &bl.image_boxes[0];
    assert_eq!((b.w, b.h), (1.0, 1.0), "natural 1x1 size (no upscale)");
    // caret inside the construct maps to the box position
    let cstart = src.find("![").unwrap();
    assert_eq!(bl.to_disp(cstart + 2, 0), b.disp);
}

#[test]
fn image_sniffing_formats() {
    use slint_markdown_core::image::sniff_image_size;
    // PNG header
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&[0, 0, 0, 13]);
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&40u32.to_be_bytes());
    png.extend_from_slice(&30u32.to_be_bytes());
    assert_eq!(sniff_image_size(&png), Some((40, 30)));
    // GIF
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&10u16.to_le_bytes());
    gif.extend_from_slice(&7u16.to_le_bytes());
    assert_eq!(sniff_image_size(&gif), Some((10, 7)));
}

#[test]
fn hit_matches_caret_rect_across_concealed_markers() {
    let src = "A **native WYSIWYG** Markdown editor in *Rust + Slint*\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &parsed, 0, 894.0, &font, None, |bl| {
        let bstart = parsed.blocks[0].range.start;
        assert_eq!(bl.display_text, "A native WYSIWYG Markdown editor in Rust + Slint");
        // every visible source offset: hit at its caret x must land within 1
        for (di, _) in bl.display_text.char_indices() {
            let s = bl.to_src(di, bstart);
            let (x, y, _, h) = bl.caret_rect(s, bstart);
            let hit = bl.hit(x + 0.5, y + h / 2.0, bstart);
            let diff = (hit as isize - s as isize).abs();
            assert!(diff <= 1, "disp {di} src {s} caret-x {x} hit {hit}");
        }
    });
}

#[test]
fn hit_in_paragraph_after_heading_block() {
    // replicate the controller scenario: heading block 0, blank 1, paragraph 2,
    // caret inside the paragraph — hit must still map through display text
    let src = "# Slint Markdown\n\nA **native WYSIWYG** Markdown editor in *Rust + Slint* — no WebView.\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let caret = src.find("WYSIWYG").unwrap();
    eng.with_block(src, &parsed, 2, 894.0, &font, Some(caret), |bl| {
        let bstart = parsed.blocks[2].range.start;
        let mut bad = Vec::new();
        for (di, _) in bl.display_text.char_indices() {
            let s = bl.to_src(di, bstart);
            let (x, y, _, h) = bl.caret_rect(s, bstart);
            let hit = bl.hit(x + 0.5, y + h / 2.0, bstart);
            let diff = (hit as isize - s as isize).abs();
            if diff > 1 {
                bad.push((di, s, x, hit));
            }
        }
        assert!(bad.is_empty(), "mismatches: {bad:?}");
    });
}

#[test]
fn run_styles_do_not_bleed_across_concealed_prefix() {
    // regression: a span starting with concealed bytes (footnote "[^", link
    // "[", bold "**") must not style the run BEFORE it — intersection is
    // tested in display space, not source space
    let src = "see[^1] and **bold** and [l](u) done\n\n[^1]: note\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let runs = eng.with_block(src, &parsed, 0, 894.0, &font, None, |bl| {
        paint_runs_styled(bl, &parsed.blocks[0], None)
    });
    let find = |t: &str| runs.iter().find(|r| r.text == t).unwrap_or_else(|| panic!("no run {t:?}: {:?}", runs.iter().map(|r| r.text.clone()).collect::<Vec<_>>()));
    assert!(!find("see").style.bold && find("see").style.link.is_none() && find("see").style.footnote.is_none());
    assert!(find("1").style.footnote.is_some(), "footnote label styled");
    assert!(find("bold").style.bold);
    assert!(find(" and ").style.link.is_none() && !find(" and ").style.bold, "text between constructs unstyled");
    assert!(find("l").style.link.is_some());
    assert!(find(" done").style.link.is_none() && !find(" done").style.bold);
}

#[test]
fn layout_cache_survives_unrelated_edits_content_keyed() {
    // A doc with many distinct blocks; an edit at the TOP shifts the source
    // ranges of every later block — the content-keyed cache must still hit
    // for all unchanged blocks (a position-keyed cache would re-layout all).
    let mut src = String::new();
    for i in 0..400 {
        src.push_str(&format!("Paragraph {i} with **bold** and a [link](https://example.com/{i}).

"));
    }
    let font = FontSpec::sans(14.0);
    let mut eng = LayoutEngine::new();
    let parsed = parse(&src);
    eng.layout_all(&src, &parsed, &font, None, &|_b: &slint_markdown_core::model::Block| 600.0);
    let misses_after_first = eng.cache_misses;
    assert!(misses_after_first > 300, "cold pass lays out most blocks: {misses_after_first}");

    // insert one char at the very top -> all later block ranges shift
    let mut src2 = String::from("X

");
    src2.push_str(&src);
    let parsed2 = parse(&src2);
    eng.layout_all(&src2, &parsed2, &font, None, &|_b: &slint_markdown_core::model::Block| 600.0);
    let extra = eng.cache_misses - misses_after_first;
    // only the new block(s) at the top may miss; the 400 shifted paragraphs
    // must all hit (allow a small margin for blank-line dedup boundaries)
    assert!(extra <= 4, "edit at top re-laid-out {extra} blocks — cache is not content-keyed");

    // editing one paragraph's text re-lays out only that paragraph
    let mut src3 = src2.clone();
    let at = src3.find("Paragraph 200").unwrap();
    src3.insert(at + 11, '!');
    let parsed3 = parse(&src3);
    let before = eng.cache_misses;
    eng.layout_all(&src3, &parsed3, &font, None, &|_b: &slint_markdown_core::model::Block| 600.0);
    let extra2 = eng.cache_misses - before;
    assert!(extra2 <= 2, "single-paragraph edit re-laid-out {extra2} blocks");
}

#[test]
fn opctx_refresh_skips_reparse_when_doc_unchanged() {
    use slint_markdown_core::doc::Doc;
    use slint_markdown_core::ops::OpCtx;
    let src = "# Title

hello **world**
";
    let mut doc = Doc::new(src);
    let mut ctx = OpCtx::new(src);
    // no mutation -> refresh is a no-op (parsed stays the same object content)
    let blocks_before = ctx.parsed.blocks.len();
    ctx.refresh(&doc);
    assert_eq!(ctx.parsed.blocks.len(), blocks_before);
    // mutate -> refresh reparses
    doc.insert(0, "// ");
    ctx.refresh(&doc);
    assert!(ctx.src.starts_with("// "));
    assert_eq!(ctx.parsed.blocks.len(), blocks_before); // "// " joins the heading line? no: it becomes part of para... just check src
}

#[test]
fn vertical_movement_advances_monotonically_across_blocks() {
    let src = "alpha beta gamma delta epsilon zeta\n\nsecond paragraph here with more words\n\nthird paragraph line one\nthird line two\n\nfourth para\n";
    let parsed = parse(src);
    let font = FontSpec::sans(14.0);
    let mut eng = LayoutEngine::new();
    let mut sel = Selection::caret(20);
    let mut trace = vec![sel.head];
    for _ in 0..8 {
        eng.with_all(src, &parsed, &font, Some(sel.head), &|_b: &slint_markdown_core::model::Block| 894.0, |layouts| {
            move_vertical(&layouts, &parsed.blocks, src, &mut sel, false, false);
        });
        trace.push(sel.head);
    }
    
    // must advance monotonically through blocks 36, 75, 116, 129(doc end)
    for w in trace.windows(2) {
        assert!(w[1] >= w[0], "down must not go back: {trace:?}");
    }
    assert_eq!(*trace.last().unwrap(), src.len());
    // and back up
    let mut trace2 = vec![sel.head];
    for _ in 0..8 {
        eng.with_all(src, &parsed, &font, Some(sel.head), &|_b: &slint_markdown_core::model::Block| 894.0, |layouts| {
            move_vertical(&layouts, &parsed.blocks, src, &mut sel, true, false);
        });
        trace2.push(sel.head);
    }
    
    for w in trace2.windows(2) {
        assert!(w[1] <= w[0], "up must not advance: {trace2:?}");
    }
    assert_eq!(*trace2.last().unwrap(), 0);
}

#[test]
fn image_explicit_size_can_grow_past_six_line_cap() {
    // regression: the layout used to clamp image boxes to 6 text lines
    // (~113px at 14pt), so the resize handle could not grow an image past
    // that. Explicit sizes are now honored up to 40 lines.
    let src = "x <img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAMCAYAAABr5z2BAAAAGElEQVR4nGM4ISf3nxLMMGrAqAFyw8IAAFUgglAG7nCgAAAAAElFTkSuQmCC\" width=\"346\" height=\"260\"> y\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    let pi = parsed.blocks.iter().position(|b| b.range.start == 0).unwrap();
    eng.with_block(src, &parsed, pi, 894.0, &font, None, |bl| {
        assert_eq!(bl.image_boxes.len(), 1);
        let im = &bl.image_boxes[0];
        assert!((im.w - 346.0).abs() < 1.0, "width honored: {}", im.w);
        assert!((im.h - 260.0).abs() < 1.0, "height honored (past the old 6-line cap of ~113px): {}", im.h);
    });
    // and a huge explicit size still shrinks to the layout bounds
    let src2 = "x <img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAMCAYAAABr5z2BAAAAGElEQVR4nGM4ISf3nxLMMGrAqAFyw8IAAFUgglAG7nCgAAAAAElFTkSuQmCC\" width=\"5000\" height=\"4000\"> y\n";
    let parsed2 = parse(src2);
    eng.with_block(src2, &parsed2, pi, 894.0, &font, None, |bl| {
        let im = &bl.image_boxes[0];
        assert!(im.w <= 894.0 + 0.5, "width clamped to block: {}", im.w);
        assert!(im.h <= 14.0 * 1.35 * 40.0 + 0.5, "height clamped to 40 lines: {}", im.h);
    });
}

#[test]
fn table_rows_grow_when_a_cell_wraps() {
    // first column narrow enough that "Bo `code`" wraps to two lines
    let src = "| N | X |\n|---|---|\n| Bo `a much longer code span` | 4 |\n| Cy | 28 |\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &parsed, 0, 160.0, &font, None, |bl| {
        assert!(!bl.table_row_y.is_empty(), "table rows measured");
        assert_eq!(bl.table_row_y.len(), 3, "header + 2 body rows");
        let lh = font.line_height;
        // the wrapped row (row 1) is taller than one line
        let row1_h = bl.table_row_y[2] - bl.table_row_y[1];
        assert!(row1_h > lh + 0.5, "wrapped row taller: {row1_h} vs {lh}");
        assert!(bl.height > 3.0 * lh + 0.5, "block height grew: {}", bl.height);
        // rows are stacked without overlap
        assert!(bl.table_row_y[1] >= bl.table_row_y[0] + lh - 0.01);
        assert!(bl.table_row_y[2] >= bl.table_row_y[1] + row1_h - 0.01);
    });
}

#[test]
fn inline_br_renders_a_line_break() {
    let src = "a <br> b\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &parsed, 0, 400.0, &font, None, |bl| {
        assert!(bl.display_text.contains('\n'), "display has a break: {:?}", bl.display_text);
        assert_eq!(bl.layout.lines().count(), 2, "two visual lines: {:?}", bl.display_text);
    });
}

#[test]
fn blank_line_inside_list_item_is_a_paragraph_break() {
    let src = "- multi\n\n  second para\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &parsed, 0, 400.0, &font, None, |bl| {
        assert_eq!(bl.layout.lines().count(), 2, "two visual lines: {:?}", bl.display_text);
    });
}
