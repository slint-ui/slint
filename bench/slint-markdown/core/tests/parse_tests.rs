//! Parse-model tests: block structure, source ranges, inline markers.

use slint_markdown_core::model::*;
use slint_markdown_core::parse::parse;

fn kinds(src: &str) -> Vec<String> {
    parse(src)
        .blocks
        .iter()
        .map(|b| match &b.kind {
            BlockKind::Blank => "blank".into(),
            BlockKind::Paragraph => "para".into(),
            BlockKind::Heading { level } => format!("h{level}"),
            BlockKind::ListItem { kind, index, .. } => {
                format!("item({:?},{index})", kind)
            }
            BlockKind::CodeBlock { lang, .. } => format!("code({lang})"),
            BlockKind::Table { .. } => "table".into(),
            BlockKind::Rule { .. } => "rule".into(),
            BlockKind::Html => "html".into(),
            BlockKind::FootnoteDef { .. } => "fndef".into(),
        })
        .collect()
}

#[test]
fn blocks_partition_source() {
    let src = "# T\n\npara\n\n- a\n- b\n\n> q\n\n```\ncode\n```\n\n| a |\n|---|\n| 1 |\n\n---\n";
    let doc = parse(src);
    let mut covered = 0;
    for b in &doc.blocks {
        assert_eq!(b.range.start, covered, "blocks must partition the source contiguously");
        covered = b.range.end;
        // lines partition the block
        let mut lc = b.range.start;
        for l in &b.lines {
            assert_eq!(l.start, lc);
            lc = l.end;
        }
        assert_eq!(lc, b.range.end);
    }
    assert_eq!(covered, src.len());
}

#[test]
fn html_block_tags_concealed_text_visible() {
    // Single-surface rule: raw HTML block TAGS never render, but the text
    // content between them is visible (never edit an HTML block blind).
    let src = "para\n\n<div class=\"x\">\ninner text\n</div>\n\nafter\n";
    let doc = parse(src);
    let hb = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::Html)).unwrap();
    let conceal = all_conceal_ranges(hb, src);
    for r in &conceal {
        let t = &src[r.clone()];
        assert!(t.starts_with('<') && t.ends_with('>'), "only tags concealed: {t:?} in {conceal:?}");
    }
    let concealed: String = conceal.iter().map(|r| &src[r.clone()]).collect();
    assert!(concealed.contains("<div class=\"x\">") && concealed.contains("</div>"), "{concealed:?}");
    assert!(!conceal.iter().any(|r| src[r.clone()].contains("inner text")), "text content stays visible: {conceal:?}");
    assert!(hb.markers.iter().all(|m| m.kind == MarkerKind::Html));
}

#[test]
fn link_def_gap_lines_are_concealed() {
    let src = "see [x][a]\n\n[a]: https://a.example \"Title\"\n[b]: https://b.example\n\nend\n";
    let doc = parse(src);
    for b in &doc.blocks {
        if matches!(b.kind, BlockKind::Blank) && b.range.start > 10 {
            for m in &b.markers {
                assert_eq!(m.kind, MarkerKind::LinkDef);
            }
            let conceal = all_conceal_ranges(b, src);
            // the def lines themselves are concealed (their newlines may
            // remain as the blank-line spacing)
            let covered: usize = conceal.iter().map(|r| r.end - r.start).sum();
            let line_bytes: usize = b.lines.iter().map(|l| l.end - l.start).sum();
            assert!(covered >= line_bytes - b.lines.len(), "def lines concealed: {conceal:?} vs lines {:?}", b.lines);
        }
    }
}

#[test]
fn kinds_basic() {
    let src = "# T\n\npara\n\n- a\n- b\n";
    assert_eq!(kinds(src), vec!["h1", "blank", "para", "blank", "item(Bullet,1)", "item(Bullet,2)"]);
}

#[test]
fn ordered_and_task_items() {
    let src = "1. a\n2. b\n\n- [ ] t\n- [x] done\n";
    let k = kinds(src);
    assert!(k[0].starts_with("item(Ordered"));
    assert!(k[1].starts_with("item(Ordered"));
    assert!(k[2].contains("Task { checked: false }"));
    assert!(k[3].contains("Task { checked: true }"));
}

#[test]
fn quote_containers() {
    let src = "> quote para\n> more\n";
    let doc = parse(src);
    let para = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::Paragraph)).unwrap();
    assert_eq!(para.containers, vec![Container::Quote]);
    // the block range starts at the line start (includes the ">" marker)
    assert_eq!(&src[para.range.clone()], "> quote para\n> more\n");
}

#[test]
fn code_block_ranges() {
    let src = "```rust\nlet x = 1;\n```\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    assert!(matches!(b.kind, BlockKind::CodeBlock { .. }));
    if let BlockKind::CodeBlock { lang, content, open_fence, close_fence, .. } = &b.kind {
        assert_eq!(lang, "rust");
        assert_eq!(&src[content.clone()], "let x = 1;\n");
        assert_eq!(&src[open_fence.clone()], "```rust\n");
        assert_eq!(close_fence.as_ref().map(|r| &src[r.clone()]), Some("```"));
    }
}

#[test]
fn inline_markers_strong() {
    let src = "a **bold** b\n";
    let doc = parse(src);
    let para = &doc.blocks[0];
    let strong: Vec<_> = para.markers.iter().filter(|m| m.kind == MarkerKind::Strong).collect();
    assert_eq!(strong.len(), 2);
    assert_eq!(&src[strong[0].range.clone()], "**");
    assert_eq!(&src[strong[1].range.clone()], "**");
    assert_eq!(&src[strong[0].construct.clone()], "**bold**");
    // bold span covers "bold"
    let bold_span = para.inlines.iter().find(|s| s.style.bold).unwrap();
    assert_eq!(&src[bold_span.range.clone()], "bold");
}

#[test]
fn inline_markers_nested() {
    let src = "**bold _em_**\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let em: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Emphasis).collect();
    assert_eq!(em.len(), 2);
    assert_eq!(&src[em[0].range.clone()], "_");
    assert_eq!(&src[em[1].range.clone()], "_");
    let strong: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Strong).collect();
    assert_eq!(&src[strong[0].range.clone()], "**");
    assert_eq!(&src[strong[1].range.clone()], "**");
}

#[test]
fn inline_markers_link_image_code_strike() {
    let src = "`c` [l](https://x) ![i](u.png) ~~s~~\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let link: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Link).collect();
    assert_eq!(link.len(), 2);
    assert_eq!(&src[link[0].range.clone()], "[");
    assert_eq!(&src[link[1].range.clone()], "](https://x)");
    let img: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Image).collect();
    assert_eq!(&src[img[0].range.clone()], "![");
    let code: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Code).collect();
    assert_eq!(&src[code[0].range.clone()], "`");
    let strike: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Strikethrough).collect();
    assert_eq!(&src[strike[0].range.clone()], "~~");
    // styles
    assert!(b.inlines.iter().any(|s| s.style.code && &src[s.range.clone()] == "c"));
    assert!(b.inlines.iter().any(|s| s.style.link.is_some() && &src[s.range.clone()] == "l"));
    assert!(b.inlines.iter().any(|s| s.style.image.is_some() && &src[s.range.clone()] == "i"));
    assert!(b.inlines.iter().any(|s| s.style.strike && &src[s.range.clone()] == "s"));
}

#[test]
fn table_block() {
    let src = "| a | b |\n|---|:-:|\n| 1 | 2 |\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    match &b.kind {
        BlockKind::Table { alignments, delimiter, header, rows } => {
            assert_eq!(alignments.len(), 2);
            assert_eq!(alignments[1], ColumnAlign::Center);
            assert_eq!(&src[delimiter.clone()], "|---|:-:|\n");
            assert_eq!(&src[header.clone()], "| a | b |\n");
            assert_eq!(rows.len(), 1);
        }
        _ => panic!("expected table"),
    }
}

#[test]
fn html_dropped_block() {
    let src = "<div>x</div>\n";
    let doc = parse(src);
    assert!(matches!(doc.blocks[0].kind, BlockKind::Html));
}

#[test]
fn list_item_marker_range() {
    let src = "- [ ] task\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    if let BlockKind::ListItem { marker, kind, .. } = &b.kind {
        assert_eq!(&src[marker.clone()], "- [ ] ");
        assert!(matches!(kind, ListKind::Task { checked: false }));
    } else {
        panic!()
    }
}

#[test]
fn conceal_all_when_caret_outside() {
    let src = "# T\n\n**b**\n";
    let doc = parse(src);
    let h = &doc.blocks[0];
    let c = conceal_ranges(h, src, None);
    assert!(c.iter().any(|r| &src[r.clone()] == "# "));
    let p = &doc.blocks[2];
    let c = conceal_ranges(p, src, None);
    assert_eq!(c.len(), 2); // both ** markers
}

#[test]
fn conceal_always_even_on_caret_line() {
    // the view is fully rendered even on the line being edited: inline
    // markers are concealed regardless of caret position
    let src = "**b** plain **c**\n";
    let doc = parse(src);
    let p = &doc.blocks[0];
    let bold_start = src.find("**b**").unwrap();
    let c = conceal_ranges(p, src, Some(bold_start + 3)); // inside first strong
    assert_eq!(c.len(), 4, "all markers concealed even with caret inside a construct");
    let c2 = conceal_ranges(p, src, None);
    assert_eq!(c2.len(), 4);
}

#[test]
fn conceal_block_prefix_on_every_line() {
    let src = "> a\n> b\n";
    let doc = parse(src);
    let p = &doc.blocks[0];
    let line2 = src.find("b").unwrap();
    let c = conceal_ranges(p, src, Some(line2));
    assert_eq!(c.len(), 2, "both quote markers concealed, incl. the caret line's");
    assert!(c.iter().all(|r| &src[r.clone()] == "> "));
    let c0 = conceal_ranges(p, src, Some(2));
    assert_eq!(c0.len(), 2);
}

#[test]
fn unclosed_fence_has_no_close_fence() {
    let src = "```rust\ncode here\n";
    let doc = parse(src);
    match &doc.blocks[0].kind {
        slint_markdown_core::model::BlockKind::CodeBlock { close_fence, content, .. } => {
            assert!(close_fence.is_none(), "unclosed fence must not treat the last line as closing");
            assert_eq!(&src[content.clone()], "code here\n");
        }
        other => panic!("expected CodeBlock, got {other:?}"),
    }
    // and it must not conceal its own content when the caret is elsewhere
    let c = conceal_ranges(&doc.blocks[0], src, Some(src.len()));
    let hidden: usize = c.iter().map(|r| r.end - r.start).sum();
    assert!(hidden < src.len(), "content must stay visible: concealed bytes = {hidden}");
}

#[test]
fn is_safe_url_strips_tabs() {
    assert!(!slint_markdown_core::sanitize::is_safe_url("java\tscript:alert(1)"));
    assert!(!slint_markdown_core::sanitize::is_safe_url("java\nscript:alert(1)"));
    assert!(slint_markdown_core::sanitize::is_safe_url("https://example.com"));
    assert!(slint_markdown_core::sanitize::is_safe_url("/relative/path"));
}

#[test]
fn setext_underline_is_concealed() {
    let src = "Title\n=====\n";
    let doc = parse(src);
    assert_eq!(kinds(src), vec!["h1"]);
    let b = &doc.blocks[0];
    assert_eq!(b.lines.len(), 2, "setext block spans title + underline");
    // caret outside/on title: underline concealed
    let c = conceal_ranges(b, src, Some(0));
    assert!(c.iter().any(|r| src[r.clone()].contains("====")), "underline concealed: {:?}", c.iter().map(|r| &src[r.clone()]).collect::<Vec<_>>());
    // caret on the underline line: still concealed (fully rendered always)
    let c2 = conceal_ranges(b, src, Some(7));
    assert!(c2.iter().any(|r| src[r.clone()].contains("====")), "underline concealed even on its own line");
}

#[test]
fn table_delimiter_always_concealed() {
    let src = "| a |\n|---|\n| 1 |\n";
    let doc = parse(src);
    let b = &doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::Table { .. })).expect("table block");
    let d = match &b.kind { BlockKind::Table { delimiter, .. } => delimiter.clone(), _ => unreachable!() };
    let c = conceal_ranges(b, src, Some(src.len() - 2));
    assert!(c.iter().any(|r| r.start <= d.start && d.end <= r.end), "delimiter concealed when caret in a row");
    let c2 = conceal_ranges(b, src, Some(d.start + 1));
    assert!(c2.iter().any(|r| r.start <= d.start && d.end <= r.end), "delimiter concealed even with caret on it");
}

#[test]
fn footnote_refs_concealed_and_defs_moved_to_end() {
    let src = "Text with a footnote[^1] here.\n\nBody para.\n\n[^1]: The definition.\n";
    let p = parse(src);
    // def block moved after the body paragraph
    let kinds: Vec<&str> = p.blocks.iter().map(|b| match &b.kind {
        BlockKind::Paragraph => "para",
        BlockKind::FootnoteDef { .. } => "fndef",
        BlockKind::Blank => "blank",
        _ => "other",
    }).collect();
    assert_eq!(kinds, vec!["para", "blank", "para", "blank", "fndef"]);
    // ref block: markers conceal "[^" and "]"
    let b0 = &p.blocks[0];
    let marker_ranges: Vec<_> = b0.markers.iter().map(|m| m.range.clone()).collect();
    assert!(marker_ranges.contains(&(20..22)));
    assert!(marker_ranges.contains(&(23..24)));
    // def block: markers conceal "[^" and "]:"
    let fd = p.blocks.iter().find(|b| matches!(b.kind, BlockKind::FootnoteDef { .. })).unwrap();
    let fm: Vec<_> = fd.markers.iter().map(|m| m.range.clone()).collect();
    let dstart = fd.range.start;
    assert!(fm.contains(&(dstart..dstart + 2)));
    assert!(fm.contains(&(dstart + 3..dstart + 5)));
}

#[test]
fn link_ref_def_lines_are_concealed() {
    let src = "See [the docs][docs].\n\n[docs]: https://example.com \"Title\"\n\nplain line\n";
    let p = parse(src);
    // the def line block has a LinkDef marker covering the whole line
    let def_block = p
        .blocks
        .iter()
        .find(|b| b.markers.iter().any(|m| m.kind == MarkerKind::LinkDef))
        .expect("def line concealed");
    let m = def_block.markers.iter().find(|m| m.kind == MarkerKind::LinkDef).unwrap();
    assert_eq!(&src[m.range.clone()], "[docs]: https://example.com \"Title\"");
    // conceal hides the whole def line (the block may start at an earlier
    // merged blank line, so check the marker range itself is covered)
    let c = all_conceal_ranges(def_block, src);
    assert!(c.iter().any(|r| r.start <= m.range.start && r.end >= m.range.end));
    // a normal bracketed text line is NOT a def
    assert!(!line_is_link_def("see [x] now", 0, 12));
    assert!(line_is_link_def("  [a]: /url", 0, 11));
}

#[test]
fn entities_decode_in_display_text() {
    use slint_markdown_core::layout::{LayoutEngine, FontSpec};
    let src = "Tom &amp; Jerry &#169; &#x41; &unknown; x\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &parsed, 0, 800.0, &font, None, |bl| {
        assert_eq!(bl.display_text, "Tom & Jerry \u{00A9} A &unknown; x");
    });
    // unit: decode_entity
    assert_eq!(decode_entity("&amp;", 0, 5), Some(("&".to_string(), 5)));
    assert_eq!(decode_entity("&#x41;", 0, 6), Some(("A".to_string(), 6)));
    assert_eq!(decode_entity("&#169;", 0, 6), Some(("\u{00A9}".to_string(), 6)));
    assert_eq!(decode_entity("&nope;", 0, 6), None);
    assert_eq!(decode_entity("plain", 0, 5), None);
}

#[test]
fn backslash_escapes_are_concealed() {
    let src = "Escaped \\*not italic\\* here.\n";
    let p = parse(src);
    let b = &p.blocks[0];
    // both backslashes are concealed markers
    let escapes = b.markers.iter().filter(|m| &src[m.range.clone()] == "\\").count();
    assert_eq!(escapes, 2);
    // and the display text has no backslash
    use slint_markdown_core::layout::{LayoutEngine, FontSpec};
    let mut eng = LayoutEngine::new();
    eng.with_block(src, &p, 0, 800.0, &FontSpec::sans(14.0), None, |bl| {
        assert_eq!(bl.display_text, "Escaped *not italic* here.");
    });
}

#[test]
fn inline_html_formatting_tags_style_content() {
    let src = "a <b>bold</b> <i>it</i> <del>gone</del> <code>x</code> <u>u</u>\n";
    let doc = parse(src);
    let p = &doc.blocks[0];
    let spans: Vec<(String, bool, bool, bool, bool)> = p
        .inlines
        .iter()
        .map(|sp| {
            (
                src[sp.range.clone()].to_string(),
                sp.style.bold,
                sp.style.italic,
                sp.style.strike,
                sp.style.code,
            )
        })
        .collect();
    let find = |needle: &str| spans.iter().find(|(t, ..)| t == needle).unwrap().clone();
    assert_eq!(find("bold"), ("bold".to_string(), true, false, false, false));
    assert_eq!(find("it"), ("it".to_string(), false, true, false, false));
    assert_eq!(find("gone"), ("gone".to_string(), false, false, true, false));
    assert_eq!(find("x"), ("x".to_string(), false, false, false, true));
    // <u> is not whitelisted: content stays plain, tag concealed
    assert_eq!(find("u"), ("u".to_string(), false, false, false, false));
    // all tags concealed
    let c = conceal_ranges(p, src, None);
    for tag in ["<b>", "</b>", "<i>", "</i>", "<del>", "</del>", "<code>", "</code>", "<u>", "</u>"] {
        let at = src.find(tag).unwrap();
        assert!(
            c.iter().any(|r| r.start == at && r.end == at + tag.len()),
            "tag {tag} concealed"
        );
    }
}

#[test]
fn inline_html_nested_and_unclosed() {
    // nested whitelisted tags stack
    let src = "<b>bold <i>both</i></b>\n";
    let doc = parse(src);
    let p = &doc.blocks[0];
    let both = p.inlines.iter().find(|sp| &src[sp.range.clone()] == "both").unwrap();
    assert!(both.style.bold && both.style.italic);
    // unclosed tag does not leak into the next block
    let src2 = "<b>leak\n\nplain\n";
    let doc2 = parse(src2);
    let plain_block = doc2.blocks.iter().find(|b| b.kind == BlockKind::Paragraph && src2[b.range.clone()].contains("plain")).unwrap();
    assert!(plain_block.inlines.iter().all(|sp| !sp.style.bold));
}

#[test]
fn atx_closing_hashes_concealed() {
    let src = "# Title ##\n\n## C# rocks\n";
    let doc = parse(src);
    let h = &doc.blocks[0];
    let c = conceal_ranges(h, src, None);
    let closing = src.find("##").unwrap(); // "# Title ##": opener is a single #, so this is the closing pair
    assert!(c.iter().any(|r| r.start == closing), "closing hashes concealed: {c:?}");
    // "# C# rocks": the # inside content is NOT a closing sequence
    let h2 = &doc.blocks[2];
    let c2 = conceal_ranges(h2, src, None);
    let hash = src.rfind('#').unwrap();
    assert!(!c2.iter().any(|r| r.start <= hash && r.end > hash), "content # stays visible");
}

#[test]
fn escaped_pipe_in_table_cell_concealed() {
    let src = "| a \\| b | c |\n|---|---|\n| x | y |\n";
    let doc = parse(src);
    let t = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::Table { .. })).unwrap();
    let c = conceal_ranges(t, src, None);
    let bs = src.find("\\|").unwrap();
    assert!(c.iter().any(|r| r.start == bs && r.end == bs + 1), "backslash before pipe concealed: {c:?}");
}

#[test]
fn collapsed_and_full_ref_link_brackets_are_concealed() {
    let src = "[a][r1] [b][] [c]\n\n[r1]: https://r1.example\n[b]: https://b.example\n[c]: https://c.example\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let conceal = all_conceal_ranges(b, src);
    // every byte of each construct except the link text is concealed
    for (label, text) in [("[a][r1]", "a"), ("[b][]", "b"), ("[c]", "c")] {
        let start = src.find(label).unwrap();
        let text_at = src.find(text).unwrap();
        for i in start..start + label.len() {
            if i < text_at || i >= text_at + text.len() {
                assert!(
                    conceal.iter().any(|r| i >= r.start && i < r.end),
                    "byte {i} ({:?}) of {label:?} concealed, conceal={conceal:?}",
                    &src[i..i + 1]
                );
            }
        }
    }
}

#[test]
fn fence_inside_list_item_is_its_own_indented_block() {
    let src = "- list with fence:\n\n  ```rust\n  fn in_list() {}\n  ```\n\nafter\n";
    let doc = parse(src);
    // blocks partition the source
    let mut covered = 0;
    for b in &doc.blocks {
        assert_eq!(b.range.start, covered);
        covered = b.range.end;
    }
    assert_eq!(covered, src.len());
    // the list item is its own block, the fence another (indented via containers)
    let item = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::ListItem { .. })).unwrap();
    assert!(src[item.range.start..item.range.end].contains("list with fence:"));
    assert!(!src[item.range.start..item.range.end].contains("```"));
    let code = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::CodeBlock { .. })).unwrap();
    assert!(src[code.range.start..code.range.end].contains("```rust"));
    assert!(code.containers.iter().any(|c| *c == Container::List), "fence block carries the list container: {:?}", code.containers);
    // the list line is NOT inside the code block, and the code content does
    // not leak the container indent
    let conceal = all_conceal_ranges(code, src);
    let content_line = code.lines.iter().find(|l| src[l.start..l.end].contains("fn in_list")).unwrap();
    let lead = content_line.start..content_line.start + 2;
    assert!(conceal.iter().any(|r| r.start <= lead.start && r.end >= lead.end), "container indent concealed: {conceal:?}");
    // paragraph after the list is intact
    assert!(doc.blocks.iter().any(|b| matches!(b.kind, BlockKind::Paragraph) && src[b.range.start..b.range.end].contains("after")));
}

#[test]
fn eol_list_markers_are_concealed_and_typed() {
    // A list marker directly at end-of-line is a valid (empty) item in
    // CommonMark; pulldown emits the item, so our marker scan must too —
    // otherwise the raw "-" / "1." paints (single-surface violation) and an
    // ordered item mis-kinds as Bullet.
    let src = "-\n1.\n2)\n+\n";
    let doc = parse(src);
    let items: Vec<&Block> = doc.blocks.iter().filter(|b| matches!(b.kind, BlockKind::ListItem { .. })).collect();
    assert_eq!(items.len(), 4, "all four lines are list items: {:?}", kinds(src));
    for b in &items {
        let (kind, marker) = match &b.kind {
            BlockKind::ListItem { kind, marker, .. } => (kind, marker.clone()),
            _ => unreachable!(),
        };
        let line = b.lines[0].clone();
        // the marker covers the marker bytes of the line (no trailing space)
        assert!(marker.start == line.start && marker.end >= line.start + 1,
            "marker covers bytes: {marker:?} line {line:?} src={:?}", &src[line.start..line.end.min(src.len())]);
        let conceal = all_conceal_ranges(b, src);
        assert!(conceal.iter().any(|r| r.start <= marker.start && r.end >= marker.end),
            "marker concealed for line {:?}: {conceal:?}", &src[line.clone()]);
        match kind {
            ListKind::Bullet => assert!(matches!(&src[marker.clone()], "-" | "+" | "*"), "bullet kind for {:?}", &src[marker.clone()]),
            ListKind::Ordered { start, delimiter } => {
                assert_eq!(*start, src[marker.start..marker.end].trim_end_matches(['.', ')']).parse::<u32>().unwrap());
                assert!(matches!(delimiter, '.' | ')'));
            }
            ListKind::Task { .. } => panic!("bare marker must not be a task item"),
        }
    }
    // "1." must be Ordered, not Bullet
    let doc2 = parse("1.\n");
    match &doc2.blocks[0].kind {
        BlockKind::ListItem { kind: ListKind::Ordered { start: 1, delimiter: '.' }, marker, .. } => {
            assert_eq!(marker.clone(), 0..2);
        }
        other => panic!("1. must parse as ordered item, got {other:?}"),
    }
    // non-markers stay non-markers: "-x" and "1.5" are paragraphs
    for src in ["-x\n", "1.5\n", "a - b\n"] {
        let doc = parse(src);
        assert!(doc.blocks.iter().all(|b| !matches!(b.kind, BlockKind::ListItem { .. })), "{src:?} must not be a list");
    }
}

#[test]
fn bare_urls_autolink_visual_only() {
    // GFM-style autolinks: bare URLs become link-styled spans but the source
    // is untouched (no markers concealed, construct == the URL text)
    let src = "see https://example.com/a?b=1 and www.example.org/x, plus [real](https://r.example) end\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let autolinks: Vec<_> = b
        .inlines
        .iter()
        .filter(|sp| {
            sp.style.link.is_some() && {
                let t = &src[sp.range.clone()];
                t.starts_with("http://") || t.starts_with("https://") || t.starts_with("www.")
            }
        })
        .map(|sp| sp.range.clone())
        .collect();
    assert_eq!(autolinks.len(), 2, "two bare URLs autolinked: {:?}", autolinks);
    assert_eq!(&src[autolinks[0].clone()], "https://example.com/a?b=1");
    assert_eq!(&src[autolinks[1].clone()], "www.example.org/x", "trailing comma trimmed");
    // the real markdown link is untouched and its URL is not re-autolinked
    assert!(b.inlines.iter().any(|sp| sp.style.link.is_some() && !{
        let t = &src[sp.range.clone()];
        t.starts_with("http://") || t.starts_with("https://") || t.starts_with("www.")
    }));
    // link_urls resolves both; www. gets an https:// prefix
    assert_eq!(doc.link_urls.get(&autolinks[0].start).map(|s| s.as_str()), Some("https://example.com/a?b=1"));
    assert_eq!(doc.link_urls.get(&autolinks[1].start).map(|s| s.as_str()), Some("https://www.example.org/x"));
    // no concealment added for the autolink (nothing hidden)
    let conceal = all_conceal_ranges(b, src);
    for a in &autolinks {
        assert!(!conceal.iter().any(|c| c.start < a.end && a.start < c.end), "autolink bytes stay visible: {a:?} {conceal:?}");
    }
    // a URL inside inline code is NOT autolinked
    let src2 = "`https://code.example` plain\n";
    let doc2 = parse(src2);
    assert!(doc2.blocks[0].inlines.iter().all(|sp| sp.style.link.is_none() || src2[sp.range.clone()].contains('[')),
        "code span not autolinked");
    // trailing unbalanced paren trimmed: (see https://x.example/a)
    let src3 = "(see https://x.example/a) done\n";
    let doc3 = parse(src3);
    let al: Vec<_> = doc3.blocks[0].inlines.iter().filter(|sp| sp.style.link.is_some()).map(|sp| sp.range.clone()).collect();
    assert_eq!(al.len(), 1);
    assert_eq!(&src3[al[0].clone()], "https://x.example/a");
}

#[test]
fn checked_task_item_text_is_struck() {
    // GFM: a checked task item renders its text struck through
    let src = "- [x] done task\n- [ ] open task\n";
    let doc = parse(src);
    let done = doc.blocks.iter().find(|b| matches!(&b.kind, BlockKind::ListItem { kind: ListKind::Task { checked: true }, .. })).unwrap();
    assert!(done.inlines.iter().any(|sp| sp.style.strike && src[sp.range.clone()].contains("done task")),
        "checked item struck: {:?}", done.inlines.iter().map(|sp| (sp.range.clone(), sp.style.strike)).collect::<Vec<_>>());
    let open = doc.blocks.iter().find(|b| matches!(&b.kind, BlockKind::ListItem { kind: ListKind::Task { checked: false }, .. })).unwrap();
    assert!(open.inlines.iter().all(|sp| !sp.style.strike), "unchecked item not struck");
}

#[test]
fn email_autolinks_visual_only() {
    // GFM email autolink: a.b@example.com becomes a mailto: link, source intact
    let src = "mail a.b@example.com or x@y.co.uk today\n";
    let doc = parse(src);
    let mails: Vec<_> = doc.blocks[0]
        .inlines
        .iter()
        .filter(|sp| sp.style.link.is_some() && src[sp.range.clone()].contains('@'))
        .map(|sp| sp.range.clone())
        .collect();
    assert_eq!(mails.len(), 2, "two emails: {:?}", mails);
    assert_eq!(&src[mails[0].clone()], "a.b@example.com");
    assert_eq!(&src[mails[1].clone()], "x@y.co.uk");
    assert_eq!(doc.link_urls.get(&mails[0].start).map(|s| s.as_str()), Some("mailto:a.b@example.com"));
    // not an email: no @ -> plain
    let doc2 = parse("plain text here\n");
    assert!(doc2.blocks[0].inlines.iter().all(|sp| sp.style.link.is_none()));
}

#[test]
fn multi_paragraph_footnote_def_is_one_block() {
    // a footnote definition with an indented continuation paragraph is ONE
    // FootnoteDef block; the continuation's indent is concealed
    let src = "[^1]: first para\n\n    second indented para\n\nafter\n";
    let doc = parse(src);
    let defs: Vec<&Block> = doc.blocks.iter().filter(|b| matches!(b.kind, BlockKind::FootnoteDef { .. })).collect();
    assert_eq!(defs.len(), 1, "single def block: {:?}", defs.iter().map(|b| b.range.clone()).collect::<Vec<_>>());
    let d = defs[0];
    assert!(src[d.range.clone()].contains("second indented para"), "continuation absorbed: {:?}", &src[d.range.clone()]);
    // the continuation indent is concealed
    let conceal = all_conceal_ranges(d, src);
    let indent_at = src.find("    second").unwrap();
    assert!(conceal.iter().any(|c| c.start <= indent_at && c.end >= indent_at + 4), "indent concealed: {conceal:?}");
    // "after" is still a plain paragraph
    assert!(doc.blocks.iter().any(|b| matches!(b.kind, BlockKind::Paragraph) && src[b.range.clone()].contains("after")));
}

#[test]
fn intraword_single_star_emphasis_parses() {
    // CommonMark: `*` may open/close emphasis intraword (`foo*bar*baz`),
    // `_` may not (`foo_bar_baz` stays literal)
    let src = "foo*bar*baz\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let em: Vec<_> = b.markers.iter().filter(|m| m.kind == MarkerKind::Emphasis).collect();
    assert_eq!(em.len(), 2);
    assert_eq!(&src[em[0].range.clone()], "*");
    assert_eq!(&src[em[1].range.clone()], "*");
    let em_span = b.inlines.iter().find(|s| s.style.italic).unwrap();
    assert_eq!(&src[em_span.range.clone()], "bar");
    let conceal = all_conceal_ranges(b, src);
    assert!(conceal.iter().any(|c| c.start == 3 && c.end == 4));
    assert!(conceal.iter().any(|c| c.start == 7 && c.end == 8));

    let src2 = "foo_bar_baz\n";
    let doc2 = parse(src2);
    assert!(doc2.blocks[0].inlines.iter().all(|s| !s.style.italic));
    assert!(doc2.blocks[0].markers.iter().all(|m| m.kind != MarkerKind::Emphasis));
}

#[test]
fn multiline_setext_title_fully_visible() {
    // a setext title may span several lines; only the underline is concealed
    let src = "line one\nline two\n=====\n\nafter\n";
    let doc = parse(src);
    let h = &doc.blocks[0];
    assert!(matches!(h.kind, BlockKind::Heading { level: 1 }));
    let conceal = all_conceal_ranges(h, src);
    // conceal starts at the end of "line two" (offset 18), not after "line one"
    assert!(conceal.iter().any(|c| c.start == 17), "conceal from last title line: {conceal:?}");
    assert!(!conceal.iter().any(|c| c.start == 8), "must not hide the first title line's newline");
}

#[test]
fn table_row_ranges_are_single_lines() {
    // pulldown can absorb a lazy continuation line into the last table row
    // range; rows must be clamped to one line each
    let src = "para **X\n| a | b |\n|---|---|\n| c | d |\ncont text\n";
    let doc = parse(src);
    for b in &doc.blocks {
        if let BlockKind::Table { rows, .. } = &b.kind {
            for r in rows {
                let interior = src[r.start..r.end].matches('\n').count();
                assert!(interior <= 1, "row range spans lines: {r:?} {:?}", &src[r.clone()]);
            }
        }
    }
}

#[test]
fn callout_tag_detected_and_concealed() {
    use slint_markdown_core::model::{all_conceal_ranges, detect_callout, CalloutKind};
    let src = "> [!NOTE]\n> body text here\n";
    let p = slint_markdown_core::parse::parse(src);
    // find the block containing the tag line
    let bi = p.blocks.iter().position(|b| b.range.start == 0).unwrap();
    let b = &p.blocks[bi];
    let (ck, tag) = detect_callout(src, b).expect("callout detected");
    assert_eq!(ck, CalloutKind::Note);
    assert_eq!(&src[tag.clone()], "[!NOTE]");
    // the tag range is concealed
    let c = all_conceal_ranges(b, src);
    assert!(c.iter().any(|r| r.start <= tag.start && tag.end <= r.end), "tag concealed: {c:?}");
    // case-insensitive + all five kinds
    for (t, want) in [("note", CalloutKind::Note), ("Tip", CalloutKind::Tip), ("IMPORTANT", CalloutKind::Important), ("warning", CalloutKind::Warning), ("CAUTION", CalloutKind::Caution)] {
        let s2 = format!("> [!{t}]\n> x\n");
        let p2 = slint_markdown_core::parse::parse(&s2);
        let b2 = &p2.blocks[0];
        assert_eq!(detect_callout(&s2, b2).map(|(k, _)| k), Some(want));
    }
    // not a callout: no quote, unknown tag, tag with trailing junk
    let p3 = slint_markdown_core::parse::parse("[!NOTE]\n");
    assert!(detect_callout("[!NOTE]\n", &p3.blocks[0]).is_none(), "needs a quote container");
    let s4 = "> [!NOPE]\n> x\n";
    let p4 = slint_markdown_core::parse::parse(s4);
    assert!(detect_callout(s4, &p4.blocks[0]).is_none(), "unknown tag");
    let s5 = "> [!NOTE]x\n> y\n";
    let p5 = slint_markdown_core::parse::parse(s5);
    assert!(detect_callout(s5, &p5.blocks[0]).is_none(), "tag must be followed by whitespace/eol");
}

#[test]
fn callout_display_text_hides_tag() {
    use slint_markdown_core::layout::*;
    use slint_markdown_core::parse::parse;
    let src = "> [!WARNING]\n> careful now\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    for (i, b) in parsed.blocks.iter().enumerate() {
        eng.with_block(src, &parsed, i, 800.0, &font, None, |bl| {
            assert!(!bl.display_text.contains("[!WARNING]"), "tag hidden in block {i}: {:?}", bl.display_text);
        });
    }
}

#[test]
fn enter_inside_callout_continues_quote() {
    use slint_markdown_core::Editor;
    use slint_markdown_core::doc::Selection;
    let src = "> [!NOTE]\n> body\n";
    let mut ed = Editor::new(src);
    // caret at end of the tag line
    let tag_end = src.find("]").unwrap() + 1;
    ed.sel = Selection::caret(tag_end);
    ed.newline();
    let out = ed.source();
    assert!(out.contains("> [!NOTE]\n> \n> body"), "quote continuation after the tag line: {out:?}");
    while ed.undo() {}
    assert_eq!(ed.source(), src);
}


#[test]
fn code_span_strips_one_padding_space_pair() {
    // CommonMark: one padding space pair is stripped when both sides have one
    let src = "`` x `` end\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let conceal = all_conceal_ranges(b, src);
    assert_eq!(conceal, vec![0..3, 4..7], "delimiters + one padding space each side concealed: {conceal:?}");
    // all-spaces content is NOT stripped
    let src2 = "`   ` end\n";
    let doc2 = parse(src2);
    let conceal2 = all_conceal_ranges(&doc2.blocks[0], src2);
    assert_eq!(conceal2, vec![0..1, 4..5], "all-spaces content kept visible: {conceal2:?}");
}

#[test]
fn atx_heading_trailing_whitespace_concealed() {
    let src = "# hi   \n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let conceal = all_conceal_ranges(b, src);
    assert!(conceal.iter().any(|r| r.start == 4 && r.end == 7), "trailing spaces concealed: {conceal:?}");
}

#[test]
fn tab_after_list_marker_is_prefix_not_content() {
    let src = "- \titem\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let le = src.len() - 1;
    let prefix = scan_line_prefix(src, 0, le);
    assert_eq!(prefix.content_start(), 3, "tab after '- ' is part of the marker prefix: {prefix:?}");
    let conceal = all_conceal_ranges(b, src);
    assert_eq!(conceal, vec![0..3], "whole '- \t' prefix concealed: {conceal:?}");
}

#[test]
fn backtick_run_with_backtick_in_info_is_not_a_fence() {
    // CommonMark: a backtick fence's info string may not contain a backtick —
    // "````x````" and "``` `x`" are paragraphs with code spans, not fences
    for src in ["````x````\n", "``` `x`\n", "```` ````\n"] {
        let doc = parse(src);
        assert!(
            matches!(doc.blocks[0].kind, BlockKind::Paragraph),
            "not a code block: {src:?} -> {:?}", doc.blocks[0].kind
        );
        // the code span content is visible
        let c = all_conceal_ranges(&doc.blocks[0], src);
        assert!(c.iter().all(|r| !(r.start == 0 && r.end >= src.len() - 1)), "whole line not concealed: {c:?}");
    }
    // a real fence still works
    let doc = parse("```rust\nx\n```\n");
    assert!(matches!(doc.blocks[0].kind, BlockKind::CodeBlock { .. }));
}

#[test]
fn html_block_conceals_only_real_tags() {
    // raw text with `<` that is not a tag must stay visible inside HTML blocks
    let src = "<script>\nvar a = 1 < 2 && *b*;\nif (a<b) x();\n</script>\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    assert!(matches!(b.kind, BlockKind::Html));
    let c = all_conceal_ranges(b, src);
    // "var a = 1 " and "if (a" are visible: no conceal range covers them
    let va = src.find("var a = 1").unwrap();
    assert!(!c.iter().any(|r| r.start <= va && va + 5 < r.end), "text after < concealed: {c:?}");
    let ifx = src.find("if (a").unwrap();
    assert!(!c.iter().any(|r| r.start <= ifx && ifx + 4 < r.end), "'if (a' concealed: {c:?}");
    // but the real tags are concealed
    let script = src.find("<script>").unwrap();
    assert!(c.iter().any(|r| r.start == script && r.end == script + 8), "open tag concealed: {c:?}");
}

#[test]
fn entities_stay_literal_inside_code_spans() {
    use slint_markdown_core::layout::{FontSpec, LayoutEngine};
    let src = "`&amp;` and &amp;\n";
    let doc = parse(src);
    let mut eng = LayoutEngine::new();
    let font = FontSpec::sans(14.0);
    eng.with_block(src, &doc, 0, 400.0, &font, None, |bl| {
        // code span shows literal &amp;, text shows decoded &
        assert!(bl.display_text.contains("&amp;"), "code keeps entity literal: {:?}", bl.display_text);
        let amp = src.find("&amp;\n").unwrap();
        assert!(bl.display_text.contains('&'), "text decodes entity: {:?}", bl.display_text);
        let _ = amp;
    });
}

#[test]
fn link_def_in_quote_and_title_on_next_line_are_concealed() {
    let src = "[x]: https://x.org\n  \"the title\"\n\nuse [x]\n\n> [q]: https://q.org\n> see [q]\n";
    let doc = parse(src);
    for b in &doc.blocks {
        let c = all_conceal_ranges(b, src);
        let bt = &src[b.range.clone()];
        if bt.contains("the title") || bt.contains("[q]:") {
            // whole line concealed -> no visible runs
            let le = b.range.end.min(src.len());
            let mut covered = b.range.start;
            for r in &c {
                if r.end <= b.range.start || r.start >= le { continue; }
                covered = covered.max(r.end);
            }
            assert!(covered >= le - 1 || c.is_empty() && bt.trim().is_empty(), "def line fully concealed: {bt:?} {c:?}");
            assert!(c.iter().any(|r| r.start <= b.range.start), "conceal from line start: {c:?}");
        }
    }
}

#[test]
fn named_css_colors_in_span_style() {
    use slint_markdown_core::parse::parse;
    // red via name, green via hex — both must style the run
    let src = "<span style=\"color:red\">r</span> <span style=\"color:#00c000\">g</span>\n";
    let doc = parse(src);
    let b = &doc.blocks[0];
    let colors: Vec<_> = b.inlines.iter().filter_map(|sp| sp.style.color).collect();
    assert!(colors.contains(&(255, 0, 0)), "named red resolved: {colors:?}");
    assert!(colors.contains(&(0, 192, 0)), "hex green resolved: {colors:?}");
}

#[test]
fn quote_depth_drop_splits_block() {
    // pulldown lazily continues the paragraph across a depth drop, giving one
    // block with 3 quote containers spanning both lines — the model must split
    // it so "> d" renders at depth 1
    let src = "> a\n> > b\n> > > c\n> d\n";
    let p = parse(src);
    let qd: Vec<usize> = p
        .blocks
        .iter()
        .map(|b| b.containers.iter().filter(|c| matches!(c, Container::Quote)).count())
        .collect();
    assert_eq!(qd, vec![1, 2, 3, 1], "quote depth per block: {qd:?}");
    let d = p.blocks.iter().find(|b| b.range.start == 18).expect("the `> d` line");
    assert_eq!(d.containers.iter().filter(|c| matches!(c, Container::Quote)).count(), 1);
}

#[test]
fn hard_break_spaces_are_concealed_in_prose() {
    let src = "para  \nnext\n";
    let p = parse(src);
    let ranges = all_conceal_ranges(&p.blocks[0], src);
    assert!(ranges.iter().any(|r| r.start == 4 && r.end == 6), "trailing 2 spaces concealed: {ranges:?}");
    // but a blank line of spaces stays fully editable
    let src2 = "a\n\n  \nb\n";
    let p2 = parse(src2);
    for b in &p2.blocks {
        if b.kind == BlockKind::Blank {
            let r = all_conceal_ranges(b, src2);
            assert!(r.is_empty(), "blank line spaces not concealed: {r:?}");
        }
    }
}

#[test]
fn loose_list_items_flagged_and_spaced() {
    use slint_markdown_core::layout::{block_spacing, FontSpec};
    let font = FontSpec { size: 16.0, line_height: 21.6, family: "x".into() };
    // blank line between items -> pulldown wraps item content in Paragraph
    // events -> the item is loose and gets paragraph-like spacing
    let loose = parse("- a\n\n- b\n");
    let tight = parse("- a\n- b\n");
    let l0 = loose.blocks.iter().any(|b| matches!(b.kind, BlockKind::ListItem { loose: true, .. }));
    let t0 = tight.blocks.iter().any(|b| matches!(b.kind, BlockKind::ListItem { loose: true, .. }));
    assert!(l0, "loose list items must be flagged");
    assert!(!t0, "tight list items must not be flagged");
    let (lt, lb) = block_spacing(&loose.blocks[0], &font);
    let (tt, tb) = block_spacing(&tight.blocks[0], &font);
    assert!(lb > tb && lt >= tt, "loose item needs bigger spacing: loose=({lt},{lb}) tight=({tt},{tb})");
    // ordered loose list too
    let ol = parse("1. a\n\n2. b\n");
    assert!(ol.blocks.iter().any(|b| matches!(b.kind, BlockKind::ListItem { loose: true, .. })));
}

#[test]
fn html_comment_block_fully_concealed() {
    let src = "<!-- multi-line\ncomment body\nends here -->\n\npara\n";
    let p = parse(src);
    let hb = p.blocks.iter().find(|b| b.kind == BlockKind::Html).expect("html block");
    let ranges = all_conceal_ranges(hb, src);
    // every byte of the comment must be covered
    let mut covered = hb.range.start;
    for r in ranges.iter().filter(|r| r.start >= hb.range.start && r.end <= hb.range.end) {
        assert!(r.start <= covered, "gap before {r:?} (covered={covered}) in {ranges:?}");
        covered = covered.max(r.end);
    }
    let comment_end = src.find("-->").unwrap() + 3;
    assert!(covered >= comment_end, "comment not fully concealed: covered={covered} ranges={ranges:?}");
}
