//! Editing-op tests: every op is exercised against expected source + selection.

use slint_markdown_core::Editor;
use slint_markdown_core::doc::Selection;

/// Run a closure on an editor with a given caret, return (source, selection).
fn run(src: &str, caret: usize, f: impl FnOnce(&mut Editor)) -> (String, Selection) {
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(caret);
    f(&mut ed);
    (ed.source(), ed.sel)
}

fn run_sel(src: &str, anchor: usize, head: usize, f: impl FnOnce(&mut Editor)) -> (String, Selection) {
    let mut ed = Editor::new(src);
    ed.sel = Selection::range(anchor, head);
    f(&mut ed);
    (ed.source(), ed.sel)
}

// ---- basic insert / delete ----

#[test]
fn insert_plain() {
    let (s, sel) = run("hello world", 5, |e| e.insert_text(" brave"));
    assert_eq!(s, "hello brave world");
    assert_eq!(sel, Selection::caret(11));
}

#[test]
fn insert_replaces_selection() {
    let (s, sel) = run_sel("hello world", 0, 5, |e| e.insert_text("bye"));
    assert_eq!(s, "bye world");
    assert_eq!(sel, Selection::caret(3));
}

#[test]
fn backspace_char() {
    let (s, sel) = run("hello", 5, |e| e.backspace());
    assert_eq!(s, "hell");
    assert_eq!(sel, Selection::caret(4));
}

#[test]
fn backspace_grapheme_cluster() {
    // family emoji is one grapheme, many bytes
    let src = "a👨‍👩‍👧b";
    let caret = src.len() - 1; // before 'b'
    let (s, sel) = run(src, caret, |e| e.backspace());
    assert_eq!(s, "ab");
    assert_eq!(sel, Selection::caret(1));
}

#[test]
fn backspace_selection() {
    let (s, sel) = run_sel("hello world", 0, 5, |e| e.backspace());
    assert_eq!(s, " world");
    assert_eq!(sel, Selection::caret(0));
}

#[test]
fn delete_forward() {
    let (s, sel) = run("hello", 0, |e| e.delete_forward());
    assert_eq!(s, "ello");
    assert_eq!(sel, Selection::caret(0));
}

#[test]
fn backspace_merges_lines() {
    let (s, sel) = run("ab\ncd", 3, |e| e.backspace());
    assert_eq!(s, "abcd");
    assert_eq!(sel, Selection::caret(2));
}

#[test]
fn delete_forward_merges_lines() {
    let (s, sel) = run("ab\ncd", 2, |e| e.delete_forward());
    assert_eq!(s, "abcd");
    assert_eq!(sel, Selection::caret(2));
}

// ---- newline ----

#[test]
fn newline_in_paragraph() {
    // Enter in a paragraph inserts a BLANK line: a real paragraph break
    // (a single \n is only a soft continuation in Markdown)
    let (s, sel) = run("hello world", 5, |e| e.newline());
    assert_eq!(s, "hello\n\n world");
    assert_eq!(sel, Selection::caret(7));
}

#[test]
fn newline_in_heading_makes_paragraph() {
    let (s, sel) = run("# title", 7, |e| e.newline());
    assert_eq!(s, "# title\n\n");
    assert_eq!(sel, Selection::caret(9));
    // and splitting mid-heading keeps BOTH parts as headings (Typora behavior)
    let (s2, sel2) = run("# title", 3, |e| e.newline());
    assert_eq!(s2, "# t\n# itle");
    assert_eq!(sel2, Selection::caret(6), "caret after the copied marker");
    // start of heading: empty heading above, rest stays a heading
    let (s3, _) = run("# title", 2, |e| e.newline());
    assert_eq!(s3, "# \n# title");
}

#[test]
fn newline_on_blank_line_adds_single_blank() {
    let (s, sel) = run("a\n\nb", 2, |e| e.newline());
    assert_eq!(s, "a\n\n\nb");
    assert_eq!(sel, Selection::caret(3));
}

#[test]
fn newline_in_quote_continues_single_line() {
    let (s, sel) = run("> quoted", 8, |e| e.newline());
    assert_eq!(s, "> quoted\n> ");
    assert_eq!(sel, Selection::caret(11));
}

#[test]
fn newline_in_bullet_list_continues() {
    let (s, sel) = run("- item", 6, |e| e.newline());
    assert_eq!(s, "- item\n- ");
    assert_eq!(sel, Selection::caret(9));
}

#[test]
fn newline_in_ordered_list_increments() {
    let (s, _) = run("3. item\n4. next", 7, |e| e.newline());
    // new item gets index+1, then the list is renumbered from the first marker
    assert_eq!(s, "3. item\n4. \n5. next");
}

#[test]
fn newline_in_empty_list_item_exits() {
    let (s, sel) = run("- ", 2, |e| e.newline());
    // exiting the list removes the marker AND adds a blank line, so the next
    // typed line is a paragraph outside the list (not a lazy continuation)
    assert_eq!(s, "\n");
    assert_eq!(sel, Selection::caret(1));
    // a non-empty doc: "- item\n- " + Enter -> "- item\n\n"
    let (s, sel) = run("- item\n- ", 9, |e| e.newline());
    assert_eq!(s, "- item\n\n");
    assert_eq!(sel, Selection::caret(8));
}

#[test]
fn newline_in_quote_continues() {
    let (s, sel) = run("> quoted", 8, |e| e.newline());
    assert_eq!(s, "> quoted\n> ");
    assert_eq!(sel, Selection::caret(11));
}

#[test]
fn newline_in_empty_quote_line_exits() {
    let (s, _) = run("> ", 2, |e| e.newline());
    // exiting the quote removes the marker and adds a blank line so the next
    // typed line is a paragraph outside the quote
    assert_eq!(s, "\n");
    let (s, _) = run("> quoted\n> ", 11, |e| e.newline());
    assert_eq!(s, "> quoted\n\n");
}

#[test]
fn newline_in_code_block_is_plain() {
    let (s, sel) = run("```\nab\n```", 5, |e| e.newline());
    assert_eq!(s, "```\na\nb\n```");
    assert_eq!(sel, Selection::caret(6));
}

// ---- backspace structure-aware ----

#[test]
fn backspace_at_content_start_removes_construct() {
    // Backspace at the first visible char removes the whole concealed
    // construct (web-editor un-format) — hidden chars are never deleted
    // one by one.
    let (s, sel) = run("- item", 2, |e| e.backspace());
    assert_eq!(s, "item", "unlist");
    assert_eq!(sel, Selection::caret(0));
    let (s, _) = run("> q", 2, |e| e.backspace());
    assert_eq!(s, "q", "unquote");
    let (s, _) = run("## t", 3, |e| e.backspace());
    assert_eq!(s, "t", "un-heading");
    // nested quote: one level per press
    let (s, _) = run("> > q", 4, |e| e.backspace());
    assert_eq!(s, "> q");
    // a caret inside the concealed range (unreachable via keyboard) just
    // skips to the visible boundary without deleting anything
    let (s, sel) = run("- item", 1, |e| e.backspace());
    assert_eq!(s, "- item");
    assert_eq!(sel, Selection::caret(0));
}

#[test]
fn backspace_at_list_item_start_outdents_when_indented() {
    // indent spaces are visible (rendered as indentation): outdent is allowed
    let (s, _) = run("  - item", 4, |e| e.backspace());
    assert_eq!(s, "- item");
}

#[test]
fn backspace_at_block_start_merges() {
    // plain line at block start: delete the preceding \n and merge
    let (s, sel) = run("para\n\nnext", 6, |e| e.backspace());
    assert_eq!(s, "para\nnext");
    assert_eq!(sel, Selection::caret(5));
    // a line starting with a concealed marker is protected: no merge, no
    // marker deletion
    let (s, _) = run("para\n\n- item", 6, |e| e.backspace());
    assert_eq!(s, "para\n\n- item", "marker line not merged");
    let (s, _) = run("para\n\n- item", 8, |e| e.backspace());
    assert_eq!(s, "para\n\nitem", "content start unlists instead of deleting hidden marker");
}

// ---- inline toggles ----

#[test]
fn toggle_strong_wraps_selection() {
    let (s, sel) = run_sel("hello world", 0, 5, |e| e.toggle_strong());
    assert_eq!(s, "**hello** world");
    assert_eq!(sel, Selection::range(2, 7));
}

#[test]
fn toggle_strong_unwraps() {
    let (s, sel) = run_sel("**hello** world", 2, 7, |e| e.toggle_strong());
    assert_eq!(s, "hello world");
    assert_eq!(sel, Selection::range(0, 5));
}

#[test]
fn toggle_strong_empty_selection_inserts_pair_on_space() {
    let (s, sel) = run("a b", 1, |e| e.toggle_strong());
    assert_eq!(s, "a**** b");
    assert_eq!(sel, Selection::caret(3));
}

#[test]
fn toggle_strong_empty_selection_wraps_word() {
    let (s, sel) = run("hello world", 2, |e| e.toggle_strong());
    assert_eq!(s, "**hello** world");
    assert_eq!(sel, Selection::range(2, 7));
    // caret inside a word wraps the whole word
    let (s, sel) = run("ab", 1, |e| e.toggle_strong());
    assert_eq!(s, "**ab**");
    assert_eq!(sel, Selection::range(2, 4));
}

#[test]
fn toggle_strong_caret_inside_unwraps() {
    let (s, _) = run("**bold**", 4, |e| e.toggle_strong());
    assert_eq!(s, "bold");
}

#[test]
fn toggle_emphasis_and_strike_and_code() {
    let (s, _) = run_sel("x", 0, 1, |e| e.toggle_emphasis());
    assert_eq!(s, "*x*");
    let (s, _) = run_sel("x", 0, 1, |e| e.toggle_strikethrough());
    assert_eq!(s, "~~x~~");
    let (s, _) = run_sel("x", 0, 1, |e| e.toggle_inline_code());
    assert_eq!(s, "`x`");
}

#[test]
fn toggle_inline_code_double_backtick_when_content_has_backtick() {
    let (s, _) = run_sel("a`b", 0, 3, |e| e.toggle_inline_code());
    assert_eq!(s, "``a`b``");
}

#[test]
fn toggle_link_wraps() {
    let (s, sel) = run_sel("site", 0, 4, |e| e.toggle_link("https://x"));
    assert_eq!(s, "[site](https://x)");
    assert_eq!(sel, Selection::range(1, 5));
}

#[test]
fn toggle_link_unwraps() {
    let (s, _) = run_sel("[site](https://x)", 1, 5, |e| e.toggle_link("https://y"));
    assert_eq!(s, "site");
}

#[test]
fn toggle_link_empty_inserts_skeleton() {
    // empty document: no word under the caret -> empty-text skeleton
    let (s, sel) = run("", 0, |e| e.toggle_link("https://x"));
    assert_eq!(s, "[](https://x)");
    assert_eq!(sel, Selection::caret(1));
}

#[test]
fn toggle_link_caret_in_word_uses_word_as_text() {
    // web-editor behavior: Ctrl+K with a collapsed caret inside a word
    // links that word
    let (s, sel) = run("see the site now", 8, |e| e.toggle_link("https://x"));
    assert_eq!(s, "see the [site](https://x) now");
    assert_eq!(sel, Selection::range(9, 13));
}

// ---- line prefix toggles ----

#[test]
fn set_heading_levels() {
    let (s, _) = run("text", 2, |e| e.set_heading(1));
    assert_eq!(s, "# text");
    let (s, _) = run("text", 2, |e| e.set_heading(3));
    assert_eq!(s, "### text");
    let (s, _) = run("### text", 5, |e| e.set_heading(0));
    assert_eq!(s, "text");
    // change level
    let (s, _) = run("# text", 4, |e| e.set_heading(2));
    assert_eq!(s, "## text");
}

#[test]
fn set_heading_preserves_quote() {
    let (s, _) = run("> text", 4, |e| e.set_heading(2));
    assert_eq!(s, "> ## text");
}

#[test]
fn block_ops_apply_with_caret_at_doc_end() {
    // regression: a bare caret at the very end of the document (offset == len)
    // must still target the last line — block ops used to no-op there
    let (s, _) = run("body", 4, |e| e.set_heading(1));
    assert_eq!(s, "# body");
    let (s, _) = run("body", 4, |e| e.toggle_bullet_list());
    assert_eq!(s, "- body");
    let (s, _) = run("body", 4, |e| e.toggle_quote());
    assert_eq!(s, "> body");
    let (s, _) = run("body", 4, |e| e.toggle_ordered_list());
    assert_eq!(s, "1. body");
    // caret at end of a middle line still targets the FOLLOWING line
    let (s, _) = run("one\ntwo", 4, |e| e.set_heading(2));
    assert_eq!(s, "one\n## two");
    // selection spanning lines still covers both
    let (s, _) = run_sel("one\ntwo", 0, 7, |e| e.set_heading(1));
    assert_eq!(s, "# one\n# two");
}

#[test]
fn toggle_bullet_list() {
    let (s, _) = run("text", 2, |e| e.toggle_bullet_list());
    assert_eq!(s, "- text");
    let (s, _) = run("- text", 4, |e| e.toggle_bullet_list());
    assert_eq!(s, "text");
}

#[test]
fn toggle_ordered_list_numbers_sequentially() {
    let (s, _) = run("a\nb", 1, |e| e.toggle_ordered_list());
    assert_eq!(s, "1. a\nb");
    // select both lines
    let (s, _) = run_sel("a\nb", 0, 3, |e| e.toggle_ordered_list());
    assert_eq!(s, "1. a\n2. b");
}

#[test]
fn toggle_task_list() {
    let (s, _) = run("text", 0, |e| e.toggle_task_list());
    assert_eq!(s, "- [ ] text");
}

#[test]
fn toggle_quote() {
    let (s, _) = run("text", 2, |e| e.toggle_quote());
    assert_eq!(s, "> text");
    let (s, _) = run("> text", 4, |e| e.toggle_quote());
    assert_eq!(s, "text");
}

#[test]
fn indent_outdent() {
    let (s, _) = run("text", 0, |e| e.indent(false));
    assert_eq!(s, "  text");
    let (s, _) = run("  text", 2, |e| e.indent(true));
    assert_eq!(s, "text");
    // Shift+Tab on a zero-indent list item un-lists it (web-editor parity)
    let (s, _) = run("- a\n- b", 7, |e| e.indent(true));
    assert_eq!(s, "- a\nb");
    // Shift+Tab on a zero-indent quote line un-quotes one level
    let (s, _) = run("> > deep\n> ", 10, |e| e.indent(true));
    assert_eq!(s, "> > deep\n");
    let (s, _) = run("> quoted", 8, |e| e.indent(true));
    assert_eq!(s, "quoted");
    // nested item still outdents by 2 spaces first
    let (s, _) = run("- a\n  - b", 9, |e| e.indent(true));
    assert_eq!(s, "- a\n- b");
}

#[test]
fn insert_rule() {
    // a rule after a text line needs a blank line first, otherwise `---`
    // would parse as a setext underline of the paragraph
    let (s, sel) = run("para", 4, |e| e.insert_rule());
    assert_eq!(s, "para\n\n---\n");
    assert_eq!(sel, Selection::caret(10));
    // on an already-blank line no extra blank is added
    let (s2, _) = run("para\n\nnext", 5, |e| e.insert_rule());
    assert_eq!(s2, "para\n\n---\nnext");
    // inside a quote the rule is nested and the blank line keeps the quote
    let (s3, _) = run("> quoted", 5, |e| e.insert_rule());
    assert_eq!(s3, "> quoted\n> \n> ---\n");
}

#[test]
fn insert_code_fence_wraps_block() {
    let (s, _) = run("code here", 0, |e| e.insert_code_fence("rust"));
    assert_eq!(s, "```rust\ncode here\n```\n");
}

// ---- movement ----

#[test]
fn moves() {
    let (_s, sel) = run("hello", 0, |e| {
        e.move_right(false);
        e.move_right(false);
    });
    assert_eq!(sel, Selection::caret(2));
    let (_, sel) = run("hello", 4, |e| {
        e.move_left(false);
        e.move_left(true); // select
    });
    assert_eq!(sel, Selection::range(3, 2));
    let (_, sel) = run("ab cd", 0, |e| e.move_word_right(false));
    assert_eq!(sel, Selection::caret(3));
    let (_, sel) = run("ab cd", 5, |e| e.move_word_left(false));
    assert_eq!(sel, Selection::caret(3));
    let (_, sel) = run("ab\ncd", 0, |e| e.move_line_end(false));
    assert_eq!(sel, Selection::caret(2));
    let (_, sel) = run("ab\ncd", 0, |e| e.move_doc_end(false));
    assert_eq!(sel, Selection::caret(5));
}

#[test]
fn collapse_selection_on_move() {
    let (_, sel) = run_sel("hello", 0, 5, |e| e.move_right(false));
    assert_eq!(sel, Selection::caret(5));
    let (_, sel) = run_sel("hello", 0, 5, |e| e.move_left(false));
    assert_eq!(sel, Selection::caret(0));
}

#[test]
fn select_all_and_word() {
    let (_, sel) = run("hello world", 2, |e| e.select_all());
    assert_eq!(sel, Selection::range(0, 11));
    let (_, sel) = run("hello world", 2, |e| e.select_word());
    assert_eq!(sel, Selection::range(0, 5));
}

// ---- undo/redo ----

#[test]
fn undo_restores_text_and_selection() {
    let mut ed = Editor::new("hello");
    ed.sel = Selection::caret(5);
    ed.insert_text(" world");
    assert_eq!(ed.source(), "hello world");
    assert!(ed.undo());
    assert_eq!(ed.source(), "hello");
    assert_eq!(ed.sel, Selection::caret(5));
    assert!(ed.redo());
    assert_eq!(ed.source(), "hello world");
    assert_eq!(ed.sel, Selection::caret(11));
}

#[test]
fn undo_coalesces_typing() {
    let mut ed = Editor::new("");
    ed.insert_text("a");
    ed.insert_text("b");
    ed.insert_text("c");
    assert_eq!(ed.source(), "abc");
    assert_eq!(ed.undo_stack.undo_depth(), 1, "typing coalesces into one transaction");
    ed.undo();
    assert_eq!(ed.source(), "");
}

#[test]
fn undo_of_structural_op() {
    let mut ed = Editor::new("- item");
    ed.sel = Selection::caret(6);
    ed.newline();
    assert_eq!(ed.source(), "- item\n- ");
    ed.undo();
    assert_eq!(ed.source(), "- item");
    assert_eq!(ed.sel, Selection::caret(6));
}

#[test]
fn undo_toggle() {
    let mut ed = Editor::new("hello");
    ed.sel = Selection::range(0, 5);
    ed.toggle_strong();
    assert_eq!(ed.source(), "**hello**");
    ed.undo();
    assert_eq!(ed.source(), "hello");
    assert_eq!(ed.sel, Selection::range(0, 5));
}

// ---- tables ----

#[test]
fn table_enter_moves_down() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell_a = src.find("a").unwrap();
    let (s, sel) = run(src, cell_a, |e| e.table_enter());
    assert_eq!(s, src);
    assert_eq!(sel.head, src.find("1").unwrap());
}

#[test]
fn table_enter_on_last_row_appends_row() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell_1 = src.find("1").unwrap();
    let (s, sel) = run(src, cell_1, |e| e.table_enter());
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(sel.head > s.find("1").unwrap());
}

#[test]
fn enter_on_pipe_line_auto_inserts_delimiter_row() {
    // typing a table header row + Enter must auto-complete the delimiter AND
    // append a fresh empty body row, with the caret in its first cell
    // (web-editor parity) — leaving the caret on the delimiter line would
    // make the next typed `|` land there and get pipe-escaped
    let (s, sel) = run("| a | b | c |\n", 13, |e| e.newline());
    assert_eq!(s, "| a | b | c |\n|---|---|---|\n|    |    |    |\n", "delimiter + body row auto-inserted: {s:?}");
    let body = s.find("|    |").unwrap();
    assert!(sel.head >= body && sel.head < s.len(), "caret in the new body row (first cell): {sel:?} vs {s:?}");
    // another Enter in the last (only) body row appends another row and
    // keeps the header's original spacing
    let (s2, sel2) = run(&s, sel.head, |e| e.newline());
    assert!(s2.starts_with("| a | b | c |\n"), "header spacing preserved: {s2:?}");
    assert_eq!(s2.lines().count(), 4, "second body row appended: {s2:?}");
    assert!(sel2.head > s2.find("---").unwrap());
    // a plain paragraph line is unaffected
    let (s3, _) = run("hello", 5, |e| e.newline());
    assert_eq!(s3, "hello\n\n");
    // a delimiter-looking line alone does not auto-table
    let (s4, _) = run("|---|---|", 9, |e| e.newline());
    assert_eq!(s4, "|---|---|\n\n");
}

#[test]
fn table_structural_edits_preserve_cell_spacing() {
    // add a row: existing cells AND the delimiter line keep their raw spacing
    let src = "| a  | b |\n| --- | --- |\n| 1  | 2 |\n";
    let cell_1 = src.find("1").unwrap();
    let (s, _) = run(src, cell_1, |e| e.table_enter());
    assert!(s.contains("| a  | b |"), "header raw spacing kept: {s:?}");
    assert!(s.contains("| 1  | 2 |"), "body raw spacing kept: {s:?}");
    assert!(s.contains("| --- | --- |"), "delimiter raw spacing kept: {s:?}");
    // but an align op (which changes the delimiter's shape) rebuilds it
    let (s2, _) = run(src, cell_1, |e| e.table_set_align(slint_markdown_core::model::ColumnAlign::Right));
    assert!(s2.contains("--:"), "align marker written: {s2:?}");
}

#[test]
fn table_tab_navigates_cells() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell_a = src.find("a").unwrap();
    let (s, sel) = run(src, cell_a, |e| e.table_tab(false));
    assert_eq!(s, src, "tab within table must not rewrite source");
    assert_eq!(sel.head, src.find("b").unwrap());
    // tab from b -> next row first cell
    let (s3, sel3) = run(src, src.find("b").unwrap(), |e| e.table_tab(false));
    assert_eq!(s3, src);
    assert_eq!(sel3.head, src.find("1").unwrap());
    // shift-tab from the first cell exits the table: caret to the previous
    // block's end, or the table's start when the table is the first block
    let (_, sel4) = run(src, cell_a, |e| e.table_tab(true));
    assert_eq!(sel4.head, 0, "table is the first block -> caret at its start");
    let src2 = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let a2 = src2.find("a |").unwrap();
    let (_, sel5) = run(src2, a2, |e| e.table_tab(true));
    // caret exits to the end of the paragraph above — NOT to the blank
    // separator's end (== table start), which would render inside the table
    assert_eq!(sel5.head, "para\n".len(), "caret exits to the end of the paragraph above");
    // two blank lines above the table: still the paragraph, never the table
    let src3 = "para\n\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let a3 = src3.find("a |").unwrap();
    let (_, sel6) = run(src3, a3, |e| e.table_tab(true));
    assert_eq!(sel6.head, "para\n".len());
    // tab past last cell appends a row
    let (s5, _) = run(src, src.find("2").unwrap(), |e| e.table_tab(false));
    assert_eq!(s5.lines().count(), 4);
}

#[test]
fn table_add_remove_row_col() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell = src.find("1").unwrap();
    let (s, _) = run(src, cell, |e| e.table_add_row());
    assert_eq!(s.lines().count(), 4);
    assert!(s.lines().nth(3).unwrap().contains('|'));
    let (s2, _) = run(&s, s.find("1").unwrap(), |e| e.table_remove_row());
    assert_eq!(s2.lines().count(), 3);
    assert!(s2.contains('a') && !s2.contains('1') && !s2.contains('2')); // the "1" row was removed
    let (s3, _) = run(src, cell, |e| e.table_add_column());
    assert_eq!(s3.lines().next().unwrap().matches('|').count(), 4); // 3 cols = 4 pipes
    let (s4, _) = run(&s3, s3.find("1").unwrap(), |e| e.table_remove_column());
    assert_eq!(s4.lines().next().unwrap().matches('|').count(), 3); // back to 2 cols
    assert!(s4.contains('b') && s4.contains('2') && !s4.contains('1')); // col of "1" removed
}

#[test]
fn insert_table() {
    let (s, sel) = run("text", 4, |e| e.insert_table(2, 3));
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines.len(), 1 + 1 + 1 + 2); // text line + header + delimiter + 2 rows
    assert!(lines[1].starts_with("|"));
    assert_eq!(lines[1].matches('|').count(), 4); // 3 cols = 4 pipes
    assert!(sel.head > s.find("|").unwrap());
}

// ---- multi-line prefix ops ----

#[test]
fn heading_applies_to_all_selected_lines() {
    let (s, _) = run_sel("a\nb\nc", 0, 5, |e| e.set_heading(2));
    assert_eq!(s, "## a\n## b\n## c");
}

#[test]
fn quote_applies_to_all_selected_lines() {
    let (s, _) = run_sel("a\nb", 0, 3, |e| e.toggle_quote());
    assert_eq!(s, "> a\n> b");
}

// ---- paste with newlines ----

#[test]
fn paste_is_raw_source_single_newline_is_soft_break() {
    // pasting "x\ny" into a list item: raw splice — the newline is a soft
    // break inside the item, NOT a new list item (markers in the pasted
    // text itself would still make items)
    let (s, _) = run("- one", 5, |e| e.paste("x\ny"));
    assert_eq!(s, "- onex\ny");
    // in a paragraph, single \n stays a soft break; blank lines make paragraphs
    let (s, _) = run("p", 1, |e| e.paste("a\nb\n\nc"));
    assert_eq!(s, "pa\nb\n\nc");
    // pasting actual markdown source renders as that markdown
    let (s, _) = run("p", 1, |e| e.paste("**b**\n- i"));
    assert_eq!(s, "p**b**\n- i");
}

// ---- regression tests for bugs found by review agents ----

#[test]
fn newline_at_prefix_start_does_not_duplicate_marker() {
    // caret inside the list marker: Enter splits at content start, the new
    // line gets the marker, the old line keeps its own (no "- - a")
    let (s, sel) = run("- a\n", 0, |e| e.newline());
    assert_eq!(s, "- \n- a\n");
    assert_eq!(sel, Selection::caret(5)); // after the inserted marker on the new line
    let (s2, _) = run("> a\n", 0, |e| e.newline());
    assert_eq!(s2, "> \n> a\n");
}

#[test]
fn newline_on_fence_line_goes_after_fence() {
    let (s, _) = run("```rust\nx\n```\n", 3, |e| e.newline());
    // caret was inside the open fence; newline lands at end of the fence line
    assert_eq!(s, "```rust\n\nx\n```\n");
}

#[test]
fn backspace_coalesces_into_one_undo() {
    let mut ed = Editor::new("hello");
    ed.sel = Selection::caret(5);
    ed.backspace();
    ed.backspace();
    ed.backspace();
    assert_eq!(ed.source(), "he");
    assert_eq!(ed.undo_stack.undo_depth(), 1, "three backspaces should coalesce into one transaction");
    ed.undo();
    assert_eq!(ed.source(), "hello");
}

#[test]
fn insert_does_not_coalesce_across_caret_move() {
    let mut ed = Editor::new("");
    ed.insert_text("a");
    ed.move_left(false);
    ed.insert_text("b");
    assert_eq!(ed.undo_stack.undo_depth(), 2, "caret moved between inserts: must not coalesce");
}

#[test]
fn delete_forward_does_not_merge_table_header() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let header_end = src.find('\n').unwrap(); // EOL of header row
    let (s, _) = run(src, header_end, |e| e.delete_forward());
    assert_eq!(s, src, "delete-forward at header EOL must not fuse header+delimiter");
    let row_start = src.find("| 1").unwrap();
    let (s2, _) = run(src, row_start, |e| e.backspace());
    assert_eq!(s2, src, "backspace at row start must not merge rows");
}

#[test]
fn insert_text_newlines_in_table_become_spaces() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell = src.find("1").unwrap();
    let (s, _) = run(src, cell, |e| e.insert_text("x\ny"));
    assert!(s.contains("x y"), "newline in cell should become a space, got: {s}");
    assert!(s.lines().count() == 3, "table must stay 3 lines, got: {s}");
}

#[test]
fn insert_text_pipes_in_table_are_escaped() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let cell = src.find("1").unwrap();
    // a typed/pasted pipe must not split the cell
    let (s, _) = run(src, cell, |e| e.insert_text("x|y"));
    assert!(s.contains("x\\|y"), "pipe escaped: {s}");
    assert!(s.lines().count() == 3, "table must stay 3 lines, got: {s}");
    // an already-escaped pipe is not double-escaped
    let (s2, _) = run(src, cell, |e| e.insert_text("x\\|y"));
    assert!(s2.contains("x\\|y") && !s2.contains("x\\\\|y"), "no double escape: {s2}");
    // multibyte text around the pipe stays intact
    let (s3, _) = run(src, cell, |e| e.insert_text("é|ü"));
    assert!(s3.contains("é\\|ü"), "utf-8 safe: {s3}");
}

#[test]
fn toggle_marker_unwraps_when_selection_includes_markers() {
    let (s, sel) = run_sel("**b**", 0, 5, |e| e.toggle_strong());
    assert_eq!(s, "b");
    assert_eq!(sel, Selection::range(0, 1));
}

#[test]
fn slice_mid_char_does_not_panic() {
    let ed = Editor::new("aé b");
    let s = ed.doc.text.slice(1..2); // mid-'é'
    assert_eq!(s, "");
    let s2 = ed.doc.text.slice(1..3);
    assert_eq!(s2, "é");
}

#[test]
fn next_grapheme_boundary_skips_whole_cluster() {
    let ed = Editor::new("👨‍👩‍👧 x");
    // offset 5 is inside the family emoji (cluster spans 0..19)
    assert_eq!(ed.doc.text.next_grapheme_boundary(5), 18);
    assert_eq!(ed.doc.text.next_grapheme_boundary(0), 18);
    assert_eq!(ed.doc.text.next_grapheme_boundary(18), 19);
}

#[test]
fn thematic_break_scans_as_rule_not_list() {
    // "- - -" / "* * *" are thematic breaks per CommonMark, not bullet lists
    for src in ["- - -\n", "* * *\n", "_ _ _\n", "- ---\n"] {
        let parsed = slint_markdown_core::parse::parse(src);
        assert!(
            matches!(parsed.blocks[0].kind, slint_markdown_core::model::BlockKind::Rule { .. }),
            "{src:?} should parse as Rule, got {:?}",
            parsed.blocks[0].kind
        );
    }
    // a plain bullet list must still scan as a list
    let parsed = slint_markdown_core::parse::parse("- item\n");
    assert!(matches!(
        parsed.blocks[0].kind,
        slint_markdown_core::model::BlockKind::ListItem { .. }
    ));
}

#[test]
fn line_start_home_end_use_caret_line() {
    let (_s, sel) = run("ab\ncd\n", 3, |e| {
        e.move_line_start(false);
    });
    assert_eq!(sel, Selection::caret(3), "home at line start of 'cd' stays at 3");
    let (_, sel2) = run("ab\ncd\n", 4, |e| {
        e.move_line_end(false);
    });
    assert_eq!(sel2, Selection::caret(5), "end on 'cd' line goes to 5 (before newline), not into next line");
}

// ---- regressions: nested-list Enter, table pipe guard, list renumber on merge ----

#[test]
fn enter_in_nested_list_keeps_indent() {
    // caret at end of the nested item: the new line must get the same indent
    let src = "- a\n  - b\n";
    let (s, sel) = run(src, src.len() - 1, |e| e.newline());
    assert_eq!(s, "- a\n  - b\n  - \n");
    assert_eq!(sel, Selection::caret(14));
}

#[test]
fn enter_in_nested_quote_list_keeps_full_prefix() {
    let src = "> - a\n";
    let (s, _sel) = run(src, src.len() - 1, |e| e.newline());
    assert_eq!(s, "> - a\n> - \n");
}

#[test]
fn backspace_cannot_delete_table_pipe() {
    let src = "| a | b |\n|---|---|\n| c | d |\n";
    // caret right after the first pipe (offset 1)
    let (s, sel) = run(src, 1, |e| e.backspace());
    assert_eq!(s, src, "separator pipe must not be deleted");
    assert_eq!(sel, Selection::caret(1));
    // delete-forward right before the first pipe (offset 0)
    let (s2, sel2) = run(src, 0, |e| e.delete_forward());
    assert_eq!(s2, src);
    assert_eq!(sel2, Selection::caret(0));
    // but a pipe INSIDE cell text (escaped or plain) far from separators is fine:
    // caret after 'a' deletes 'a' normally
    let (s3, _) = run(src, 3, |e| e.backspace());
    assert_eq!(s3, "|  | b |\n|---|---|\n| c | d |\n");
}

#[test]
fn backspace_at_ordered_item_start_is_noop() {
    // backspace at the start of a list item must not merge it into the
    // previous item nor delete the concealed "2. " marker
    let src = "1. a\n2. b\n3. c\n";
    let (s, _sel) = run(src, 5, |e| e.backspace());
    assert_eq!(s, "1. a\n2. b\n3. c\n");
}

#[test]
fn toggle_image_wrap_and_unwrap() {
    // wrap selection
    let (s, sel) = run_sel("see the cat now", 8, 11, |e| e.toggle_image());
    assert_eq!(s, "see the ![cat]() now", "empty URL: popup opens for the source");
    assert_eq!(sel, Selection::range(10, 13), "alt text selected");
    // unwrap: select exactly the alt text of the image, toggle again
    let (s2, sel2) = run_sel(&s, 10, 13, |e| e.toggle_image());
    assert_eq!(s2, "see the cat now");
    assert_eq!(sel2, Selection::caret(11));
    // empty selection inserts an empty image, caret in the URL parens
    let (s3, sel3) = run("abc", 3, |e| e.toggle_image());
    assert_eq!(s3, "abc![]()");
    assert_eq!(sel3, Selection::caret(7));
    // caret inside an image selects its alt text
    let (s4, sel4) = run("x ![pic](a.png) y", 5, |e| e.toggle_image());
    assert_eq!(s4, "x ![pic](a.png) y");
    assert_eq!(sel4, Selection::range(4, 7));
}

#[test]
fn toggle_task_check_flips_box() {
    let src = "- [ ] todo\n- [x] done\n";
    let (s, _) = run(src, 3, |e| e.toggle_task_check());
    assert_eq!(s, "- [x] todo\n- [x] done\n");
    let (s2, _) = run(&s, 12, |e| e.toggle_task_check());
    assert_eq!(s2, "- [x] todo\n- [ ] done\n");
    // not a task line: no-op
    let (s3, _) = run("plain\n", 2, |e| e.toggle_task_check());
    assert_eq!(s3, "plain\n");
}
#[test]
fn table_row_then_col_delete() {
    let src = "| Name | Age | City |\n|:-----|----:|------|\n| Ann  |  31 | Oslo |\n| Bo   |   4 | Rome |\n";
    let mut ed = Editor::new(src);
    let bo = ed.source().find("Bo").unwrap();
    ed.sel = Selection::caret(bo);
    ed.table_remove_row();
    assert!(!ed.source().contains("Rome") && ed.source().contains("Oslo"));
    // remove column 1 (Age) via the header cell
    let age = ed.source().find("Age").unwrap();
    ed.sel = Selection::caret(age);
    ed.table_remove_column();
    assert!(!ed.source().contains("Age") && ed.source().contains("Oslo"));
}

#[test]
fn table_ops_roundtrip_crlf() {
    // CRLF sources: a stray '\r' in a cell would make the serialized table
    // unparseable (the whole block degrades to a paragraph)
    let src = "| Name | Age | City |\r\n|:-----|----:|------|\r\n| Ann  |  31 | Oslo |\r\n| Bo   |   4 | Rome |\r\n";
    let mut ed = Editor::new(src);
    let bo = ed.source().find("Bo").unwrap();
    ed.sel = Selection::caret(bo);
    ed.table_remove_row();
    let s = ed.source();
    assert!(!s.contains('\r') || s.matches('\r').count() == s.matches("\r\n").count(), "no lone CR after round-trip: {s:?}");
    assert!(
        slint_markdown_core::parse::parse(&s).blocks.iter().any(|b| matches!(b.kind, slint_markdown_core::model::BlockKind::Table { .. })),
        "still parses as a table: {s:?}"
    );
    let age = s.find("Age").unwrap();
    ed.sel = Selection::caret(age);
    ed.table_remove_column();
    assert!(!ed.source().contains("Age"));
}

#[test]
fn select_word_is_whitespace_delimited() {
    // caret inside "world": selects exactly "world" (up to whitespace both sides)
    let (_s, sel) = run("hello world foo", 8, |e| e.select_word());
    assert_eq!(sel, Selection::range(6, 11));
    // caret inside "foo" at its end
    let (_s, sel2) = run("hello world foo", 14, |e| e.select_word());
    assert_eq!(sel2, Selection::range(12, 15));
    // caret on the space right after "hello": selects "hello" (left word)
    let (_s, sel3) = run("hello world", 5, |e| e.select_word());
    assert_eq!(sel3, Selection::range(0, 5));
    // trailing punctuation is trimmed (web-editor double-click selects the
    // word, not "foo,")
    let (_s, sel4) = run("foo, bar", 1, |e| e.select_word());
    assert_eq!(sel4, Selection::range(0, 3));
}

#[test]
fn cycle_heading_levels() {
    let src = "text\n";
    let (s, _) = run(src, 1, |e| e.cycle_heading());
    assert_eq!(s, "# text\n");
    let (s, _) = run(&s, 3, |e| e.cycle_heading());
    assert_eq!(s, "## text\n");
    let (s, _) = run("###### deep\n", 3, |e| e.cycle_heading());
    assert_eq!(s, "deep\n", "h6 cycles back to paragraph");
}

#[test]
fn caret_skips_concealed_markers() {
    // "# Title": left from end of "Title" walks T-i-t-l-e then stops at the
    // first visible byte (2) — at the document start the caret never moves
    // into the concealed "# " (typing there would corrupt the heading)
    let src = "# Title\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(7); // end of "Title"
    for _ in 0..5 { ed.move_left(false); }
    assert_eq!(ed.sel.head, 2, "after 5 lefts from 7, caret at content start (2), not inside '# '");
    ed.move_left(false);
    assert_eq!(ed.sel.head, 2, "at doc start left stays on the first visible byte, never inside '# '");
    // right from 0 lands at 2 (skips "# ")
    ed.sel = Selection::caret(0);
    ed.move_right(false);
    assert_eq!(ed.sel.head, 2);
    // backspace right after a concealed inline marker skips, not deletes
    let src2 = "a **b** c\n";
    let mut ed2 = Editor::new(src2);
    // caret at 7 = right after the closing "**" (a **b**| c)
    ed2.sel = Selection::caret(7);
    ed2.backspace();
    assert_eq!(ed2.source(), src2, "concealed ** must not be deleted by backspace");
    assert_eq!(ed2.sel.head, 5, "caret skipped over the closing ** to just after 'b'");
    ed2.backspace();
    assert_eq!(ed2.source(), "a **** c\n", "next backspace deletes the visible 'b', markers kept");
    assert_eq!(ed2.sel.head, 4);
}

#[test]
fn toggle_strong_splits_partial_selection() {
    // "**aa bb cc**", select "bb" (5..7), toggle -> only "bb" loses bold.
    // The split expands over the adjacent spaces so the delimiters stay
    // whitespace-flanked and CommonMark pairs them as siblings, not nested
    // ("**aa **bb** cc**" would render all-bold).
    let (s, sel) = run_sel("**aa bb cc**", 5, 7, |e| e.toggle_strong());
    assert_eq!(s, "**aa** bb **cc**");
    // selection covers the expanded plain range " bb " (markers included)
    assert_eq!(sel, Selection::range(6, 10));
    // the result really parses as bold/plain/bold
    let ed = Editor::new(&s);
    let b = &ed.ctx.parsed.blocks[0];
    let styles: Vec<(String, bool)> = b
        .inlines
        .iter()
        .map(|sp| (ed.source()[sp.range.clone()].to_string(), sp.style.bold))
        .collect();
    assert_eq!(
        styles,
        vec![
            ("aa".to_string(), true),
            (" bb ".to_string(), false),
            ("cc".to_string(), true)
        ]
    );
    // italic too
    let (s, _) = run_sel("*aa bb cc*", 4, 6, |e| e.toggle_emphasis());
    assert_eq!(s, "*aa* bb *cc*");
    // strike
    let (s, _) = run_sel("~~aa bb cc~~", 5, 7, |e| e.toggle_strikethrough());
    assert_eq!(s, "~~aa~~ bb ~~cc~~");
    // code span (backtick runs pair by length; no whitespace expansion)
    let (s, _) = run_sel("`aa bb cc`", 4, 6, |e| e.toggle_inline_code());
    assert_eq!(s, "`aa `bb` cc`");
}

#[test]
fn move_left_past_line_leading_marker_goes_to_prev_line() {
    // mid-document H2: left from the first rendered char must leave the line
    // ("para\n\n## Head\n": 'H' is at byte 9, 'para' ends at byte 4)
    let src = "para\n\n## Head\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(9); // before the first rendered char of "Head"
    ed.move_left(false);
    assert_eq!(ed.sel.head, 5, "skips '## ' and lands at end of previous (blank) line");
    // and left keeps walking the previous line normally
    ed.move_left(false);
    assert_eq!(ed.sel.head, 4);
}

#[test]
fn move_right_into_line_leading_marker_lands_at_content_start() {
    // "para\n\n## Head\n": right from end of "para" (4) walks 4 -> 5 -> 9
    // (content start of the heading), never landing inside "## "
    let src = "para\n\n## Head\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(4);
    ed.move_right(false);
    assert_eq!(ed.sel.head, 5);
    ed.move_right(false);
    assert_eq!(ed.sel.head, 9, "skips '## ' and lands at content start");
    ed.move_right(false);
    assert_eq!(ed.sel.head, 10, "then walks normally");
}

#[test]
fn delete_forward_never_exposes_concealed_markers() {
    // end of "para": delete merges the blank line up, then joins the heading
    // content WITHOUT exposing the "## " marker (ProseMirror join semantics)
    let (s, _) = run("para\n\n## Head\n", 4, |e| e.delete_forward());
    assert_eq!(s, "para\n## Head\n");
    let (s, _) = run("para\n## Head\n", 4, |e| e.delete_forward());
    assert_eq!(s, "paraHead\n", "heading content joins, marker is consumed");
    // joining a list item into the previous item consumes the marker too
    let (s, _) = run("1. a\n2. b\n", 4, |e| e.delete_forward());
    assert_eq!(s, "1. ab\n", "next item's marker is consumed on join");
    // joining a task item consumes "- [ ] " as well
    let (s, _) = run("- a\n- [ ] b\n", 3, |e| e.delete_forward());
    assert_eq!(s, "- ab\n");
    // regression: a nested line starts with VISIBLE indent before its
    // concealed marker — the join must still consume the whole hidden prefix
    // (previously only a hidden first byte triggered the prefix-consuming join)
    let (s, _) = run("- a\n  - b\n", 3, |e| e.delete_forward());
    assert_eq!(s, "- ab\n", "indented nested item's marker is consumed on join");
    let (s, _) = run("- a\n  > q\n", 3, |e| e.delete_forward());
    assert_eq!(s, "- aq\n", "indented quote line's marker is consumed on join");
    // a code fence is never pulled up
    let (s, _) = run("para\n```\nx\n```\n", 4, |e| e.delete_forward());
    assert_eq!(s, "para\n```\nx\n```\n");
    // but merging two plain paragraph lines still works
    let (s, _) = run("aa\nbb\n", 2, |e| e.delete_forward());
    assert_eq!(s, "aabb\n");
}

#[test]
fn link_at_set_url_remove() {
    let src = "see [the docs](https://slint.dev) now\n";
    let mut ed = Editor::new(src);
    // caret inside link text
    ed.sel = Selection::caret(8);
    let (_, construct, text, url) = ed.link_at_caret().expect("caret in link");
    assert_eq!(&src[text.clone()], "the docs");
    assert_eq!(url, "https://slint.dev");
    // set a new URL
    ed.set_link_url(&construct, "https://example.org");
    assert_eq!(ed.source(), "see [the docs](https://example.org) now\n");
    // remove the link, text stays
    let (_, construct, _, _) = ed.link_at_caret().unwrap();
    ed.remove_link(&construct);
    assert_eq!(ed.source(), "see the docs now\n");
    // caret outside any link
    ed.sel = Selection::caret(1);
    assert!(ed.link_at_caret().is_none());
}

#[test]
fn toggle_strong_across_blocks() {
    // selection spanning two paragraphs: each gets wrapped
    // ("aa bb\n\ncc dd\n", sel 1..9 covers "a bb" of para 1 and "cc" of para 2)
    let src = "aa bb\n\ncc dd\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::range(1, 9);
    ed.toggle_strong();
    assert_eq!(ed.source(), "a**a bb**\n\n**cc** dd\n");
    // fully-marked lines + select-all unwraps them (ProseMirror semantics)
    let src2 = "**aa**\n\n**bb**\n";
    let mut ed2 = Editor::new(src2);
    ed2.sel = Selection::range(0, src2.len());
    ed2.toggle_strong();
    assert_eq!(ed2.source(), "aa\n\nbb\n");
}

#[test]
fn toggle_strong_across_heading_does_not_wrap_marker() {
    let src = "## head\n\nbody\n";
    let mut ed = Editor::new(src);
    // select from the heading line start through the whole body line
    ed.sel = Selection::range(0, 14);
    ed.toggle_strong();
    let s = ed.source();
    assert!(s.contains("## **head**"), "heading marker not wrapped: {s:?}");
    assert!(s.contains("**body**"), "body wrapped: {s:?}");
}

#[test]
fn hard_break_insert_and_render() {
    let src = "aa bb\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(2);
    ed.hard_break();
    assert_eq!(ed.source(), "aa  \n bb\n");
    // backspace at the start of the continuation removes the whole break
    ed.sel = Selection::caret(5);
    ed.backspace();
    assert_eq!(ed.source(), "aa bb\n");
}

#[test]
fn hard_break_renders_as_line_break_not_space() {
    use slint_markdown_core::layout::{FontSpec, LayoutEngine};
    use slint_markdown_core::parse::parse;
    let src = "aa  \nbb\n";
    let parsed = parse(src);
    let mut eng = LayoutEngine::new();
    let bl = eng.layout_block(src, &parsed, 0, 400.0, &FontSpec::sans(14.0), None);
    assert_eq!(bl.display_text, "aa\nbb", "hard break keeps the newline");
    assert_eq!(bl.layout.lines().count(), 2);
}

#[test]
fn autopair_brackets_and_quotes() {
    let mut ed = Editor::new("ab\n");
    ed.sel = Selection::caret(2); // end of "ab"
    ed.type_char('(');
    assert_eq!(ed.source(), "ab()\n");
    assert_eq!(ed.sel.head, 3, "caret between the pair");
    // typing the closer over the auto-inserted one just moves past it
    ed.type_char(')');
    assert_eq!(ed.source(), "ab()\n", "no doubling when typing the closer");
    // backspace over the empty pair deletes both
    ed.backspace();
    ed.backspace();
    assert_eq!(ed.source(), "ab\n");
    // quotes don't pair mid-word (apostrophe in "don't")
    let mut ed2 = Editor::new("dont\n");
    ed2.sel = Selection::caret(3);
    ed2.type_char('\'');
    assert_eq!(ed2.source(), "don't\n", "no pair after a letter");
    // ...but do pair after whitespace
    let mut ed3 = Editor::new("say \n");
    ed3.sel = Selection::caret(4);
    ed3.type_char('"');
    assert_eq!(ed3.source(), "say \"\"\n");
    assert_eq!(ed3.sel.head, 5);
    // no pairing inside code spans: a plain insert happens instead
    let mut ed4 = Editor::new("`x` y\n");
    ed4.sel = Selection::caret(2); // inside the code span
    ed4.type_char('(');
    assert_eq!(ed4.source(), "`x(` y\n");
}

#[test]
fn autopair_emphasis_chars() {
    // `*` after whitespace pairs as `**` with the caret between
    let mut ed = Editor::new("say \n");
    ed.sel = Selection::caret(4);
    ed.type_char('*');
    assert_eq!(ed.source(), "say **\n");
    assert_eq!(ed.sel.head, 5, "caret between the pair");
    // typing `*` over its own closer overtypes (no nesting)
    ed.type_char('*');
    assert_eq!(ed.source(), "say **\n");
    assert_eq!(ed.sel.head, 6);
    // text, then literal closing stars: `**bold**` types cleanly and renders bold
    for c in "bold".chars() {
        ed.type_char(c);
    }
    ed.type_char('*');
    assert_eq!(ed.source(), "say **bold*\n", "no pair after a word char");
    ed.type_char('*');
    assert_eq!(ed.source(), "say **bold**\n", "no pair after the same char");
    assert_eq!(ed.sel.head, 12);
    assert!(ed
        .ctx
        .parsed
        .blocks[0]
        .markers
        .iter()
        .any(|m| m.kind == slint_markdown_core::model::MarkerKind::Strong));
    // `*` mid-word never pairs
    let mut ed2 = Editor::new("abc\n");
    ed2.sel = Selection::caret(3);
    ed2.type_char('*');
    assert_eq!(ed2.source(), "abc*\n");
    ed2.type_char('d');
    ed2.type_char('e');
    ed2.type_char('f');
    assert_eq!(ed2.source(), "abc*def\n");
    // `_` and `~` pair the same way after whitespace
    let mut ed3 = Editor::new("a \n");
    ed3.sel = Selection::caret(2);
    ed3.type_char('_');
    assert_eq!(ed3.source(), "a __\n");
    assert_eq!(ed3.sel.head, 3);
    let mut ed4 = Editor::new("a \n");
    ed4.sel = Selection::caret(2);
    ed4.type_char('~');
    assert_eq!(ed4.source(), "a ~~\n");
    // backspace over the empty `**` pair deletes both
    ed4.backspace();
    ed4.sel = Selection::caret(2);
    ed4.type_char('*');
    ed4.backspace();
    assert_eq!(ed4.source(), "a \n");
    // no pairing inside code blocks (a single literal `*`, never `**`)
    let mut ed5 = Editor::new("```\nx\n```\n");
    ed5.sel = Selection::caret(5);
    ed5.type_char('*');
    assert!(ed5.source().contains('*'));
    assert!(!ed5.source().contains("**"), "no auto-pair in code block: {:?}", ed5.source());
}

#[test]
fn backtick_pairing_yields_typeable_fences() {
    // a single backtick still auto-pairs for inline code…
    let mut ed = Editor::new("");
    ed.type_char('`');
    assert_eq!(ed.source(), "``");
    assert_eq!(ed.sel.head, 1, "caret between the pair");
    // …typing the closer moves past it…
    ed.type_char('`');
    assert_eq!(ed.source(), "``");
    assert_eq!(ed.sel.head, 2);
    // …and a third backtick inserts literally, so ``` is typeable as a fence
    ed.type_char('`');
    assert_eq!(ed.source(), "```", "fence run is not eaten by pairing");
    assert_eq!(ed.sel.head, 3);
    // typing x then a closing backtick makes an inline code span
    let mut ed2 = Editor::new("");
    ed2.type_char('`');
    ed2.type_char('x');
    ed2.type_char('`');
    assert_eq!(ed2.source(), "`x`");
    assert_eq!(ed2.sel.head, 3, "caret moved past the closer");
}

#[test]
fn autolink_url_on_space() {
    let mut ed = Editor::new("see \n");
    ed.sel = Selection::caret(4);
    ed.insert_text("https://slint.dev ");
    assert_eq!(ed.source(), "see [https://slint.dev](https://slint.dev) \n");
    // a second bare URL right after a link also linkifies
    let mut ed2 = Editor::new("[https://slint.dev](https://slint.dev) \n");
    ed2.sel = Selection::caret(ed2.source().len() - 1); // before the newline
    ed2.insert_text("https://x.org ");
    assert_eq!(ed2.source(), "[https://slint.dev](https://slint.dev) [https://x.org](https://x.org) \n");
    // not a URL: no link
    let mut ed3 = Editor::new("hello \n");
    ed3.sel = Selection::caret(6);
    ed3.insert_text("world ");
    assert_eq!(ed3.source(), "hello world \n");
}

// ---------------------------------------------------------------------------
// find & replace
// ---------------------------------------------------------------------------

#[test]
fn find_ranges_basic_and_case_insensitive() {
    let ed = Editor::new("Foo foo FOO bar\nfoo\n");
    let m = ed.find_ranges("foo");
    assert_eq!(m.len(), 4);
    let src = ed.source();
    for r in &m {
        assert_eq!(src[r.clone()].to_lowercase(), "foo");
    }
    assert!(ed.find_ranges("").is_empty());
    assert!(ed.find_ranges("zzz").is_empty());
}

#[test]
fn find_ranges_skips_concealed_markers() {
    // "##" of a heading is concealed: searching for "#" must not match it
    let ed = Editor::new("# Title\n- item\n");
    assert!(ed.find_ranges("#").is_empty());
    assert!(ed.find_ranges("- ").is_empty());
    // but visible text is found
    assert_eq!(ed.find_ranges("Title").len(), 1);
    assert_eq!(ed.find_ranges("item").len(), 1);
}

#[test]
fn find_ranges_unicode() {
    let ed = Editor::new("héllo wörld hÉLLO\n");
    let m = ed.find_ranges("héllo");
    assert_eq!(m.len(), 2);
}

#[test]
fn replace_all_replaces_every_match() {
    let mut ed = Editor::new("cat dog cat\ncat\n");
    let n = ed.replace_all("cat", "fox");
    assert_eq!(n, 3);
    assert_eq!(ed.source(), "fox dog fox\nfox\n");
}

#[test]
fn replace_all_empty_query_is_noop() {
    let mut ed = Editor::new("abc\n");
    assert_eq!(ed.replace_all("", "x"), 0);
    assert_eq!(ed.source(), "abc\n");
}

#[test]
fn replace_range_replaces_one_and_moves_selection() {
    let mut ed = Editor::new("hello world hello\n");
    ed.sel = Selection::caret(17);
    let m = ed.find_ranges("hello");
    assert_eq!(m.len(), 2);
    ed.replace_range(&m[0], "bye");
    assert_eq!(ed.source(), "bye world hello\n");
    // selection was at the end, past the replaced range: shifted by -2
    assert_eq!(ed.sel.head, 15);
}

#[test]
fn find_then_replace_all_roundtrip_undo() {
    let mut ed = Editor::new("a b a b a\n");
    let n = ed.replace_all("a", "c");
    assert_eq!(n, 3);
    assert_eq!(ed.source(), "c b c b c\n");
    ed.undo();
    assert_eq!(ed.source(), "a b a b a\n");
}

#[test]
fn select_line_selects_whole_line_without_newline() {
    let mut ed = Editor::new("first line\nsecond line here\nthird\n");
    ed.sel = Selection::caret(15); // inside "second line here"
    ed.select_line();
    assert_eq!(&ed.source()[ed.sel.start()..ed.sel.end()], "second line here");
    // caret at line start still selects that line
    ed.sel = Selection::caret(11);
    ed.select_line();
    assert_eq!(&ed.source()[ed.sel.start()..ed.sel.end()], "second line here");
}

#[test]
fn footnote_def_target_jump() {
    let ed = Editor::new("See[^a] and[^b].\n\n[^a]: Alpha.\n[^b]: Beta.\n");
    // caret inside the first ref ("[^a]" at 4..8): jump to def label
    let src = ed.source();
    let def_a = src.find("[^a]:").unwrap();
    assert_eq!(ed.footnote_def_target(5), Some(def_a + 2));
    let def_b = src.find("[^b]:").unwrap();
    assert_eq!(ed.footnote_def_target(12), Some(def_b + 2));
    // caret in plain text: no jump
    assert_eq!(ed.footnote_def_target(1), None);
}

#[test]
fn tab_indent_restarts_nested_ordered_numbering() {
    // indenting "2. b" under "1. a" must restart the nested list at 1
    let mut ed = Editor::new("1. a\n2. b\n3. c\n");
    ed.sel = Selection::caret(6); // in "2. b"
    ed.indent(false);
    // Tab indents by the marker width ("2. " = 3) so the item really nests
    // under "1. " (2 spaces would keep it a sibling and break numbering);
    // nested level restarts at 1; the remaining top-level item shifts down
    assert_eq!(ed.source(), "1. a\n   1. b\n2. c\n");
    // outdent back: resumes the parent sequence
    ed.indent(true);
    assert_eq!(ed.source(), "1. a\n2. b\n3. c\n");
}

#[test]
fn bullet_between_ordered_items_does_not_consume_numbers() {
    // CommonMark: a bullet item is a DIFFERENT list from an ordered one, so
    // indenting "2. epsilon" must not renumber "1. delta" to "2."
    let mut ed = Editor::new("- gamma\n1. delta\n2. epsilon\n");
    let off = ed.source().find("epsilon").unwrap();
    ed.sel = Selection::caret(off);
    ed.indent(false);
    // indented by the "2. " marker width (3) so it nests under "1. delta"
    assert_eq!(ed.source(), "- gamma\n1. delta\n   1. epsilon\n");
    // same for a marker change '.' -> ')': new list, written start kept
    let mut ed = Editor::new("1. a\n2. b\n");
    let off = ed.source().find("b").unwrap();
    ed.sel = Selection::caret(off);
    ed.indent(false);
    assert_eq!(ed.source(), "1. a\n   1. b\n");
}

#[test]
fn line_editing_move_duplicate_delete() {
    // move line down / up (length-preserving swap, caret follows the line)
    let (s, sel) = run("aaa\nbbb\nccc\n", 5, |e| e.move_line(false)); // caret in "bbb"
    assert_eq!(s, "aaa\nccc\nbbb\n");
    assert_eq!(sel, Selection::caret(9)); // "bbb" now at 8..11, caret rel 1 -> 9
    let (s, sel) = run("aaa\nbbb\nccc\n", 5, |e| e.move_line(true));
    assert_eq!(s, "bbb\naaa\nccc\n");
    assert_eq!(sel, Selection::caret(1));
    // no-op at the edges
    let (s, _) = run("aaa\nbbb\n", 1, |e| e.move_line(true));
    assert_eq!(s, "aaa\nbbb\n");
    let (s, _) = run("aaa\nbbb", 5, |e| e.move_line(false));
    assert_eq!(s, "aaa\nbbb");
    // duplicate line (caret stays on the original)
    let (s, sel) = run("aaa\nbbb\n", 5, |e| e.duplicate_line());
    assert_eq!(s, "aaa\nbbb\nbbb\n");
    assert_eq!(sel, Selection::caret(5));
    // duplicate the last line without trailing newline
    let (s, _) = run("aaa\nbbb", 5, |e| e.duplicate_line());
    assert_eq!(s, "aaa\nbbb\nbbb");
    // delete line removes the newline too; caret lands on the next line
    let (s, sel) = run("aaa\nbbb\nccc\n", 5, |e| e.delete_line());
    assert_eq!(s, "aaa\nccc\n");
    assert_eq!(sel, Selection::caret(4));
    // delete the last line: preceding newline goes with it
    let (s, _) = run("aaa\nbbb", 5, |e| e.delete_line());
    assert_eq!(s, "aaa");
    // selection spanning three lines moves all of them
    let (s, _) = run_sel("aaa\nbbb\nccc\nddd\n", 1, 12, |e| e.move_line(false));
    assert_eq!(s, "ddd\naaa\nbbb\nccc\n");
}

#[test]
fn line_editing_in_table_swaps_rows_not_delimiter() {
    let src = "| h |\n|---|\n| a |\n| b |\n";
    // move body row "| a |" down: swaps with "| b |"
    let off = src.find("a").unwrap();
    let (s, _) = run(src, off, |e| e.move_line(false));
    assert_eq!(s, "| h |\n|---|\n| b |\n| a |\n");
    // moving the header row down would hit the delimiter: refused
    let (s, _) = run(src, 2, |e| e.move_line(false));
    assert_eq!(s, src);
    // delete line in a table removes the row
    let off = src.find("a").unwrap();
    let (s, _) = run(src, off, |e| e.delete_line());
    assert_eq!(s, "| h |\n|---|\n| b |\n");
}

#[test]
fn remove_image_construct_removes_whole() {
    // images are removed whole (not unwrapped to alt text); links unwrap
    let mut ed = Editor::new("a ![alt](img.png) b\n");
    let off = ed.source().find("alt").unwrap();
    ed.sel = Selection::caret(off);
    let (_, construct, _, _) = ed.link_at_caret().unwrap();
    ed.remove_link(&construct);
    assert_eq!(ed.source(), "a  b\n");
    let mut ed = Editor::new("a [txt](https://x) b\n");
    let off = ed.source().find("txt").unwrap();
    ed.sel = Selection::caret(off);
    let (_, construct, _, _) = ed.link_at_caret().unwrap();
    ed.remove_link(&construct);
    assert_eq!(ed.source(), "a txt b\n");
}

#[test]
fn table_align_and_resize_column() {
    use slint_markdown_core::model::ColumnAlign;
    let mut ed = Editor::new("| a | b |\n|---|---|\n| 1 | 2 |\n");
    let off = ed.source().find("b").unwrap();
    ed.sel = Selection::caret(off);
    ed.table_set_align(ColumnAlign::Right);
    assert!(ed.source().contains("|---|--:|"), "delimiter: {}", ed.source());
    ed.table_set_align(ColumnAlign::Center);
    assert!(ed.source().contains("|---|:-:|"), "delimiter: {}", ed.source());
    // resize the column of "b" to 6 content chars: every cell padded
    let off = ed.source().find("b").unwrap();
    ed.sel = Selection::caret(off);
    ed.table_set_col_width(6);
    let s = ed.source();
    assert!(s.contains("b     "), "padded header cell: {s}");
    assert!(s.contains("2     "), "padded body cell: {s}");
    // caret stayed in the same cell (content start of the header cell)
    assert_eq!(ed.sel.head, s.find('b').unwrap());
    // shrink below minimum clamps to 3
    ed.table_set_col_width(1);
    assert!(ed.source().contains("b  "), "clamped: {}", ed.source());
}

#[test]
fn nested_ordered_lists_number_per_level() {
    let mut ed = Editor::new("1. a\n  1. x\n  2. y\n2. b\n");
    // Enter at end of "  2. y" continues the nested list at 3
    let off = ed.source().find("2. y").unwrap() + 4;
    ed.sel = Selection::caret(off);
    ed.newline();
    assert_eq!(ed.source(), "1. a\n  1. x\n  2. y\n  3. \n2. b\n");
    // Enter at end of "1. a" inserts a top-level item numbered 2, pushing
    // the rest down
    let off2 = ed.source().find("1. a").unwrap() + 4;
    ed.sel = Selection::caret(off2);
    ed.newline();
    assert_eq!(ed.source(), "1. a\n2. \n  1. x\n  2. y\n  3. \n3. b\n");
}

#[test]
fn enter_in_paragraph_makes_real_paragraph_break() {
    let mut ed = Editor::new("first para\nsecond line soft\n");
    // caret at end of "first para": Enter -> blank line -> new paragraph
    ed.sel = Selection::caret(10);
    ed.newline();
    // exactly ONE blank line (the existing newline counts as the line end)
    assert_eq!(ed.source(), "first para\n\nsecond line soft\n");
    // caret lands past the blank line, on the new (empty) paragraph's line,
    // so typed text starts a new paragraph instead of soft-breaking into it
    assert_eq!(ed.sel.head, 12);
}

#[test]
fn consecutive_blank_lines_stay_separate_blocks() {
    // WYSIWYG parity (Word/Typora): each Enter on an empty line must visibly
    // add another empty line, so blank lines are NOT merged into one block.
    let p = slint_markdown_core::parse::parse("a\n\n\n\nb\n");
    let blanks = p.blocks.iter().filter(|b| matches!(b.kind, slint_markdown_core::model::BlockKind::Blank)).count();
    assert_eq!(blanks, 3, "each blank line is its own block: {:?}", p.blocks.iter().map(|b| b.range.clone()).collect::<Vec<_>>());
    assert_eq!(p.blocks.len(), 5); // para, blank x3, para

    // pressing Enter repeatedly at the end of a paragraph keeps adding lines
    let mut ed = Editor::new("hello\n");
    ed.sel = Selection::caret(5);
    ed.newline();
    assert_eq!(ed.source(), "hello\n\n"); // one blank line, not two
    assert_eq!(ed.sel.head, 7); // past the blank line = the new paragraph's line
    ed.newline();
    assert_eq!(ed.source(), "hello\n\n\n"); // second Enter adds a second line
    assert_eq!(ed.sel.head, 8);
    ed.newline();
    assert_eq!(ed.source(), "hello\n\n\n\n");
    assert_eq!(ed.sel.head, 9);
    // and the caret block index advances each time (visible new line)
    let p2 = slint_markdown_core::parse::parse(&ed.source());
    let bi = p2.block_index_for_offset(ed.sel.head);
    assert_eq!(bi, 3, "caret on the last blank block");
    while ed.undo() {}
    assert_eq!(ed.source(), "hello\n");
}

#[test]
fn insert_image_construct() {
    let mut ed = Editor::new("hello world\n");
    ed.sel = Selection::caret(6);
    ed.insert_image("pic", "shots/red.png");
    assert_eq!(ed.source(), "hello ![pic](shots/red.png)world\n");
    // caret at end of the construct (popup trigger zone)
    assert_eq!(ed.sel.head, 6 + "![pic](shots/red.png)".len());
    // replaces a selection
    ed.sel = Selection::range(0, 5);
    ed.insert_image("x", "y.png");
    assert_eq!(ed.source(), "![x](y.png) ![pic](shots/red.png)world\n");
}

#[test]
fn image_path_detection() {
    assert!(slint_markdown_core::image::is_image_path("C:\\a\\b.PNG"));
    assert!(slint_markdown_core::image::is_image_path("photo.jpeg"));
    assert!(!slint_markdown_core::image::is_image_path("notes.txt"));
    assert!(!slint_markdown_core::image::is_image_path("noext"));
}

// ---- paste as plain text ----

#[test]
fn plain_text_to_source_escapes_metachars() {
    use slint_markdown_core::ops::plain_text_to_source;
    assert_eq!(plain_text_to_source("a*b_c `d`"), r"a\*b\_c \`d\`");
    assert_eq!(plain_text_to_source("# head\n- item\n1. x"), "\\# head\n\\- item\n1\\. x");
    assert_eq!(plain_text_to_source("[t](u) ![a](b)"), r"\[t\]\(u\) \!\[a\]\(b\)");
    assert_eq!(plain_text_to_source("> quote\n| t |"), "\\> quote\n\\| t \\|");
    assert_eq!(plain_text_to_source("a\r\nb\rc"), "a\nb\nc");
    // escaped source contains no live markup: the escapes are concealed
    let src = plain_text_to_source("**bold** # not a heading");
    assert!(src.contains(r"\*\*bold\*\*"));
    let ed = Editor::new(&src);
    let concealed = slint_markdown_core::model::all_conceal_ranges(&ed.ctx.parsed.blocks[0], ed.source().as_str());
    assert!(!concealed.is_empty());
}

#[test]
fn paste_plain_into_paragraph_keeps_escapes() {
    use slint_markdown_core::ops::plain_text_to_source;
    let pasted = plain_text_to_source("**not bold**");
    let (s, _) = run("para ", 5, |e| e.insert_text(&pasted));
    assert_eq!(s, r"para \*\*not bold\*\*");
}

// ---- drag-to-move (move_range) ----
// "AA BB CC\n": A0 A1 sp2 B3 B4 sp5 C6 C7 nl8 — byte-exact splice checks

#[test]
fn move_range_forward() {
    // move "BB" (3..5) to just before the newline (8): adj = 8-2 = 6
    let (s, sel) = run("AA BB CC\n", 0, |e| e.move_range(3..5, 8));
    assert_eq!(s, "AA  CCBB\n");
    assert_eq!(sel, Selection::range(6, 8));
}

#[test]
fn move_range_backward() {
    // move "CC" (6..8) to the start: adj = 0
    let (s, sel) = run("AA BB CC\n", 0, |e| e.move_range(6..8, 0));
    assert_eq!(s, "CCAA BB \n");
    assert_eq!(sel, Selection::range(0, 2));
}

#[test]
fn move_range_is_one_undo_step() {
    let mut ed = Editor::new("AA BB CC\n");
    ed.sel = Selection::caret(0);
    ed.move_range(3..5, 8);
    assert_eq!(ed.source(), "AA  CCBB\n");
    ed.undo();
    assert_eq!(ed.source(), "AA BB CC\n");
}

#[test]
fn move_range_into_table_row_collapses_newlines() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n\nxx yy\n";
    // move "xx yy\n" (31..37) into the first cell (offset 3)
    let (s, _) = run(src, 0, |e| e.move_range(31..37, 3));
    assert_eq!(s.lines().next(), Some("| axx yy  | b |"), "got: {s:?}");
    assert!(!s.contains("xx yy\n"), "got: {s:?}");
}


#[test]
fn footnote_jump_both_ways() {
    let ed = Editor::new("Text with a note[^abc] here.\n\nMore.\n\n[^abc]: the definition\n");
    let src = ed.source();
    let ref_at = src.find("[^abc]").unwrap();
    let def_at = src.rfind("[^abc]").unwrap();
    // ref -> def label
    let t = ed.footnote_def_target(ref_at + 3).unwrap();
    assert!(t >= def_at && t < def_at + 6, "ref jumps into def, got {t}");
    // def label -> back to ref
    let back = ed.footnote_def_target(def_at + 2).unwrap();
    assert_eq!(back, ref_at, "def label jumps back to the ref");
}

#[test]
fn double_click_word_trims_concealed_markers() {
    // "**native** WYSIWYG": double-click inside "native" selects just the
    // visible word, not the concealed ** markers
    let src = "A **native** WYSIWYG\n";
    let word_at = src.find("native").unwrap();
    let (s, sel) = run(src, word_at, |e| e.select_word());
    assert_eq!(s, src);
    assert_eq!(&src[sel.start()..sel.end()], "native");
    // plain word unchanged
    let w2 = src.find("WYSIWYG").unwrap();
    let (_, sel2) = run(src, w2, |e| e.select_word());
    assert_eq!(&src[sel2.start()..sel2.end()], "WYSIWYG");
}

#[test]
fn reference_style_links_resolve_url() {
    let ed = Editor::new("See [the docs][doc].\n\n[doc]: https://docs.example.com\n");
    let src = ed.source();
    let link_at = src.find("[the docs]").unwrap();
    let (kind, construct, text, url) = ed.link_at_offset(link_at + 3).expect("ref link resolves");
    assert!(matches!(kind, slint_markdown_core::model::MarkerKind::Link));
    assert_eq!(&src[text], "the docs");
    assert_eq!(url, "https://docs.example.com");
    assert_eq!(&src[construct.clone()], "[the docs][doc]");
    // editing the URL rewrites the construct to inline form
    let mut ed2 = Editor::new("See [the docs][doc].\n\n[doc]: https://docs.example.com\n");
    ed2.sel = Selection::caret(link_at + 3);
    let (_, construct2, _, _) = ed2.link_at_caret().unwrap();
    ed2.set_link_url(&construct2, "https://new.example.com");
    assert!(ed2.source().contains("[the docs](https://new.example.com)"), "got: {}", ed2.source());
    // removing the link keeps the text
    let mut ed3 = Editor::new("See [the docs][doc].\n\n[doc]: https://x\n");
    ed3.sel = Selection::caret(ed3.source().find("[the docs]").unwrap() + 3);
    let (_, c3, _, _) = ed3.link_at_caret().unwrap();
    ed3.remove_link(&c3);
    assert!(ed3.source().contains("See the docs."), "got: {}", ed3.source());
}

#[test]
fn reference_style_image_resolves() {
    let src = "![alt][img]\n\n[img]: shots/red.png\n";
    let doc = slint_markdown_core::parse::parse(src);
    let img_at = src.find("![alt]").unwrap();
    assert_eq!(doc.link_urls.get(&img_at).map(|s| s.as_str()), Some("shots/red.png"));
}

#[test]
fn paste_normalizes_crlf() {
    let (s, _) = run("x", 1, |e| e.insert_text("a\r\nb\rc\n"));
    assert_eq!(s, "xa\nb\nc\n");
    // inside a table cell all line breaks collapse to spaces
    let (s, _) = run("| a |\n|---|\n| 1 |\n", 3, |e| e.insert_text("x\r\ny\nz"));
    assert_eq!(s, "| ax y z |\n|---|\n| 1 |\n");
}


#[test]
fn word_movement_skips_concealed_markers() {
    // "**bold** x": ctrl+left from end must stop at word starts, never
    // inside the concealed ** markers (0..2 and 6..8)
    let src = "**bold** x\n";
    let (s, sel) = run(src, src.len() - 1, |e| e.move_word_left(false));
    assert_eq!(s, src);
    assert_eq!(sel.head, 9, "start of x");
    let (_, sel) = run(src, sel.head, |e| e.move_word_left(false));
    assert_eq!(sel.head, 2, "start of bold (past the opening **)");
    let (_, sel) = run(src, 2, |e| e.move_word_right(false));
    assert_eq!(sel.head, 9, "ctrl+right from bold start skips the closing ** to x");
}

#[test]
fn backspace_at_inline_construct_start_unformats() {
    // caret at the start of the bold text: Backspace removes the `**`
    // markers, keeps the text (web-editor behavior)
    let (s, sel) = run("**bold**", 2, |e| e.backspace());
    assert_eq!(s, "bold");
    assert_eq!(sel.head, 0);
    // link: removes `[]()` keeping the text
    let (s, _) = run("[link](https://x.example)", 1, |e| e.backspace());
    assert_eq!(s, "link");
    // code span
    let (s, _) = run("`code`", 1, |e| e.backspace());
    assert_eq!(s, "code");
    // caret in the middle of the opening marker just skips over it
    let (s, sel) = run("**bold**", 1, |e| e.backspace());
    assert_eq!(s, "**bold**");
    assert_eq!(sel.head, 0);
}

#[test]
fn delete_at_inline_construct_end_unformats() {
    let (s, sel) = run("**bold**", 6, |e| e.delete_forward());
    assert_eq!(s, "bold");
    assert_eq!(sel.head, 4);
    let (s, _) = run("[link](https://x.example)", 5, |e| e.delete_forward());
    assert_eq!(s, "link");
}

#[test]
fn backspace_inside_construct_text_deletes_normally() {
    let (s, _) = run("**bold**", 5, |e| e.backspace());
    assert_eq!(s, "**bod**");
}

#[test]
fn backspace_never_touches_concealed_fence_bytes() {
    // inside a fence in a list item: no backspace position on the fence line
    // may modify the source (concealed bytes are skipped, not deleted — and
    // a concealed backtick pair must not look like an empty auto-pair)
    let src = "- list with fence:\n\n  ```rust\n  fn in_list() {}\n  ```\n\nafter\n";
    for at in [20usize, 21, 22, 23, 24, 25, 30, 31] {
        let (s, _) = run(src, at, |e| e.backspace());
        assert_eq!(s, src, "backspace at {at} must not modify concealed fence bytes");
    }
    // top-level fence likewise
    let src2 = "```rust\nfn x() {}\n```\n";
    for at in [1usize, 2, 3, 4] {
        let (s, _) = run(src2, at, |e| e.backspace());
        assert_eq!(s, src2, "top-level fence backspace at {at}");
    }
    // merging two CONTENT lines inside a fence still works
    let src3 = "```\nab\ncd\n```\n";
    let at = src3.find("cd").unwrap();
    let (s, _) = run(src3, at, |e| e.backspace());
    assert_eq!(s, "```\nabcd\n```\n", "content line merge inside fence: {s:?}");
    // a real empty auto-pair still deletes both chars
    let (s, _) = run("()", 1, |e| e.backspace());
    assert_eq!(s, "");
}

#[test]
fn line_block_ops_skip_blank_lines() {
    // applying a bullet list to a selection spanning blank lines must not
    // turn the blank lines into empty list items
    let src = "one\n\ntwo\n\nthree\n";
    let (s, _) = run_sel(src, 0, src.len(), |e| e.toggle_bullet_list());
    assert_eq!(s, "- one\n\n- two\n\n- three\n", "blank lines stay blank: {s:?}");
    // heading likewise
    let (s, _) = run_sel(src, 0, src.len(), |e| e.set_heading(2));
    assert_eq!(s, "## one\n\n## two\n\n## three\n");
    // quote likewise
    let (s, _) = run_sel(src, 0, src.len(), |e| e.toggle_quote());
    assert_eq!(s, "> one\n\n> two\n\n> three\n");
}

#[test]
fn block_type_conversion_removes_old_marker() {
    // list item -> heading drops the bullet; heading -> list drops the '#'
    let (s, _) = run("- one\n", 0, |e| e.set_heading(1));
    assert_eq!(s, "# one\n", "bullet removed on heading: {s:?}");
    let (s, _) = run("# one\n", 0, |e| e.toggle_bullet_list());
    assert_eq!(s, "- one\n", "heading marker removed on list: {s:?}");
    // cycle through levels
    let (s, _) = run("# one\n", 0, |e| e.cycle_heading());
    assert_eq!(s, "## one\n");
    let mut ed = Editor::new("###### one\n");
    ed.sel = Selection::caret(0);
    ed.cycle_heading();
    assert_eq!(ed.source(), "one\n", "H6 cycles back to paragraph");
}

#[test]
fn enter_inside_inline_construct_keeps_markers_balanced() {
    // splitting `**bold**` mid-text must close the marker before the break
    // and reopen it after — otherwise the unbalanced `**` renders as raw text
    let (s, sel) = run("**bold**", 4, |e| e.newline());
    assert_eq!(s, "**bo**\n\n**ld**", "balanced bold halves: {s:?}");
    assert_eq!(sel.head, 4 + 2 + 2 + 2);
    // links: both halves stay links
    let (s, _) = run("[my link](https://x.example)", 6, |e| e.newline());
    assert_eq!(s, "[my li](https://x.example)\n\n[nk](https://x.example)");
    // nested emphasis: inner closes before outer
    let (s, _) = run("**bold *it***", 9, |e| e.newline());
    assert_eq!(s, "**bold *i***\n\n***t***", "nested: {s:?}");
    // code span
    let (s, _) = run("`code`", 2, |e| e.newline());
    assert_eq!(s, "`c`\n\n`ode`");
    // in a list item: marker copied AND inline construct reopened
    let (s, _) = run("- **bold**", 6, |e| e.newline());
    assert_eq!(s, "- **bo**\n- **ld**", "list + bold: {s:?}");
    // in a quote
    let (s, _) = run("> **bold**", 6, |e| e.newline());
    assert_eq!(s, "> **bo**\n> **ld**", "quote + bold: {s:?}");
    // at a construct boundary (not strictly inside) nothing is duplicated
    let (s, _) = run("**bold**", 2, |e| e.newline());
    assert_eq!(s, "**\n\nbold**", "boundary split unchanged: {s:?}");
}

#[test]
fn delete_selection_partial_construct_removes_whole_markers() {
    // selecting from mid-bold through the closing marker: the orphaned
    // opening `**` must be deleted too, not left as visible raw text
    let (s, _) = run_sel("**bold** tail", 3, 12, |e| {
        let d = e.ctx.clone();
        let _ = d;
        e.apply_no_undo(|d, sel, ctx| { slint_markdown_core::ops::delete_selection(d, sel, ctx); });
    });
    assert_eq!(s, "bl", "orphan markers removed: {s:?}");
    // selecting only the bold TEXT: the now-empty `**…**` markers go away
    let (s, _) = run_sel("**bold** tail", 2, 7, |e| {
        e.apply_no_undo(|d, sel, ctx| { slint_markdown_core::ops::delete_selection(d, sel, ctx); });
    });
    assert_eq!(s, " tail");
    // fully covering the construct deletes it whole (markers included)
    let (s, _) = run_sel("**bold** tail", 0, 8, |e| {
        e.apply_no_undo(|d, sel, ctx| { slint_markdown_core::ops::delete_selection(d, sel, ctx); });
    });
    assert_eq!(s, " tail");
    // a selection not touching any construct is unchanged
    let (s, _) = run_sel("**bold** tail", 9, 13, |e| {
        e.apply_no_undo(|d, sel, ctx| { slint_markdown_core::ops::delete_selection(d, sel, ctx); });
    });
    assert_eq!(s, "**bold** ", "tail-only deletion: {s:?}");
}

#[test]
fn move_range_partial_construct_moves_whole_construct() {
    // dragging a range that starts inside `**bold**` must move the whole
    // construct, not orphan a delimiter
    let mut ed = Editor::new("**bold** tail\n");
    let mut sel = Selection::range(3, 8); // "ld** " — partial construct
    let mut ctx = ed.ctx.clone();
    slint_markdown_core::ops::move_range(&mut ed.doc, &mut sel, 3..8, 14, &mut ctx);
    ed.ctx = ctx;
    let s = ed.source();
    assert!(s.contains("**bold**"), "construct kept whole after move: {s:?}");
    assert!(!s[..s.len().saturating_sub(2)].contains("**bo") || s.contains("**bold**"));
}

#[test]
fn set_construct_alt_edits_image_alt() {
    let mut ed = Editor::new("a ![old](img.png) b\n");
    let off = ed.source().find("old").unwrap();
    ed.sel = Selection::caret(off);
    let (_, construct, _, _) = ed.link_at_caret().unwrap();
    ed.set_construct_alt(&construct, "new alt]");
    assert_eq!(ed.source(), "a ![new alt\\]](img.png) b\n");
    // links: text replaced too
    let mut ed = Editor::new("a [txt](https://x) b\n");
    let off = ed.source().find("txt").unwrap();
    ed.sel = Selection::caret(off);
    let (_, construct, _, _) = ed.link_at_caret().unwrap();
    ed.set_construct_alt(&construct, "label");
    assert_eq!(ed.source(), "a [label](https://x) b\n");
}

#[test]
fn table_remove_deletes_whole_block() {
    let mut ed = Editor::new("before\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nafter\n");
    let off = ed.source().find("a").unwrap();
    ed.sel = Selection::caret(off);
    ed.table_remove();
    assert_eq!(ed.source(), "before\n\nafter\n");
    // caret at the old table start
    assert_eq!(ed.sel.head, 8);
}

#[test]
fn code_block_fence_lines_are_immovable_and_undeletable() {
    // block-type ops must not corrupt a code fence
    let (s, _) = run("```\ncode\n```\n", 6, |e| e.set_heading(2));
    assert_eq!(s, "```\ncode\n```\n");
    let (s, _) = run("```\ncode\n```\n", 6, |e| e.toggle_bullet_list());
    assert_eq!(s, "```\ncode\n```\n");
    // moving the opening fence line is refused; interior lines can move
    let (s, _) = run("```\na\nb\n```\n", 5, |e| e.move_line(true)); // on "```"
    assert_eq!(s, "```\na\nb\n```\n");
    let (s, _) = run("```\na\nb\n```\n", 5, |e| e.move_line(false)); // "a" down
    assert_eq!(s, "```\nb\na\n```\n");
    // moving the last interior line down across the closing fence: refused
    let (s, _) = run("```\na\nb\n```\n", 7, |e| e.move_line(false)); // "b" down
    assert_eq!(s, "```\na\nb\n```\n");
    // deleting the fence line is refused; deleting an interior line works
    let (s, _) = run("```\na\n```\n", 1, |e| e.delete_line());
    assert_eq!(s, "```\na\n```\n");
    let (s, _) = run("```\na\n```\n", 5, |e| e.delete_line());
    assert_eq!(s, "```\n```\n");
    // Enter inside a code block auto-indents
    let mut ed = Editor::new("```\n    indented\n```\n");
    let off = ed.source().find("indented").unwrap() + "indented".len();
    ed.sel = Selection::caret(off);
    ed.newline();
    assert_eq!(ed.source(), "```\n    indented\n    \n```\n");
    assert_eq!(ed.sel.head, off + 5);
}

#[test]
fn toggle_strong_with_cjk_text_no_panic() {
    // selection after multibyte chars: s-mlen must not slice mid-char
    let src = "你好 world 日本語\n";
    let off = src.find("world").unwrap();
    let (s, sel) = run_sel(src, off, off + 5, |e| e.toggle_strong());
    assert_eq!(s, "你好 **world** 日本語\n");
    assert_eq!(sel, Selection::range(off + 2, off + 7));
    // unwrap works too
    let off = s.find("world").unwrap();
    let (s2, _) = run_sel(&s, off, off + 5, |e| e.toggle_strong());
    assert_eq!(s2, "你好 world 日本語\n");
    // selection reaching the construct's inner END now splits (web-editor
    // semantics): the closing marker is removed and re-placed after the
    // preceding word — "你好" stays bold, "world" loses it. No panic, no
    // mid-char slice even though offsets land inside 好.
    let src2 = "**你好 world**\n";
    let off = src2.find("world").unwrap();
    let (s3, _) = run_sel(src2, off, off + 5, |e| e.toggle_strong());
    assert_eq!(s3, "**你好** world\n");
    // strictly inside: splits the construct (whitespace-flanked delimiters
    // pair as siblings, so the bold becomes "你好" and "日本")
    let src3 = "**你好 world 日本**\n";
    let off = src3.find("world").unwrap();
    let (s4, _) = run_sel(src3, off, off + 5, |e| e.toggle_strong());
    assert_eq!(s4, "**你好** world **日本**\n");
}

#[test]
fn table_add_column_on_ragged_table_does_not_panic() {
    // regression: body row wider than the delimiter row — ncols() is the max
    // row width (3) but alignments/delimiter have 2, and Vec::insert at 3 on a
    // len-2 vec panicked
    let (s, _) = run("| a | b |\n|---|---|\n| 1 | 2 | 3 |\n", 30, |e| e.table_add_column());
    assert!(s.contains("| a | b |"), "{s:?}");
    // GFM: the ragged extra cell ("3") is dropped at parse; add_column then
    // extends the real 2-column grid to 3 columns everywhere
    assert!(!s.contains("3"), "ragged extra cell truncated: {s:?}");
    assert!(s.contains("---|---|---|"), "delimiter extended: {s:?}");
    // align ops with the caret past the grid must not panic either
    let (s, _) = run("| a | b |\n|---|---|\n| 1 | 2 | 3 |\n", 30, |e| e.table_set_align(slint_markdown_core::model::ColumnAlign::Right));
    assert!(s.contains("--:"), "{s:?}");
}

#[test]
fn lone_cr_is_a_line_ending_for_block_partition() {
    // regression: pulldown-cmark treats a lone \r as a line ending, but
    // split_lines used to split only on \n, producing overlapping blocks
    use slint_markdown_core::parse::parse;
    for src in ["[^x]:<\r#", "a\rb\r\rc", "[^x]:<\r## é\\n\t👋🏻", "# h\r\npara\r", "- a\r- b\r"] {
        let parsed = parse(src);
        let mut covered = 0;
        let mut sorted: Vec<_> = parsed.blocks.iter().collect();
        sorted.sort_by_key(|b| b.range.start);
        for b in sorted {
            assert_eq!(b.range.start, covered, "blocks contiguous in {src:?} (block {:?})", b.kind);
            covered = b.range.end;
        }
        assert_eq!(covered, src.len(), "blocks cover source in {src:?}");
    }
}

#[test]
fn find_ranges_match_case_and_whole_word() {
    use slint_markdown_core::ops::{find_ranges, find_ranges_opts};
    use slint_markdown_core::OpCtx;
    let ctx = OpCtx::new("Foo foo FOO food foo_bar foo\n");
    // default: case-insensitive substring (Foo foo FOO food foo_bar foo = 6)
    let r = find_ranges(&ctx, "foo");
    assert_eq!(r.len(), 6);
    // match case: foo, food, foo_bar, foo = 4 (Foo/FOO excluded)
    let r = find_ranges_opts(&ctx, "foo", true, false);
    assert_eq!(r.len(), 4);
    // whole word excludes food/foo_bar: Foo foo FOO foo = 4
    let r = find_ranges_opts(&ctx, "foo", false, true);
    assert_eq!(r.len(), 4);
    let r = find_ranges_opts(&ctx, "foo", true, true);
    assert_eq!(r.len(), 2, "case + whole word: foo foo");
}

#[test]
fn select_block_selects_whole_block_without_trailing_newline() {
    let (s, sel) = run("aaa\n\nbbb ccc\nddd\n", 12, |e| e.select_block());
    assert_eq!(&s[sel.start()..sel.end()], "bbb ccc\nddd");
}

#[test]
fn backspace_unsetext_and_indented_code_outdent() {
    // Backspace at a setext title's start removes the underline (un-setext)
    let (s, _) = run("Title\n===\n", 0, |e| e.backspace());
    assert_eq!(s, "Title\n");
    // mid-title caret just deletes a char (un-setext only at the title start)
    let (s, _) = run("Title\n===\n", 2, |e| e.backspace());
    assert_eq!(s, "Ttle\n===\n");
    // Backspace at an indented-code line's content start removes the 4-space
    // indent (outdents to a paragraph)
    let (s, _) = run("    code line\n", 4, |e| e.backspace());
    assert_eq!(s, "code line\n");
}

#[test]
fn enter_continues_html_and_footnote_blocks_with_single_newline() {
    let (s, _) = run("<div>\nx\n</div>\n", 6, |e| e.newline());
    assert_eq!(s, "<div>\n\nx\n</div>\n", "single \n continuation inside the html block");
    let (s, _) = run("[^1]: note text\n", 6, |e| e.newline());
    // the new line is indented 4 spaces so it stays part of the definition
    // (CommonMark continuation) instead of detaching into a stray paragraph
    assert_eq!(s, "[^1]: \n    note text\n");
}

#[test]
fn inline_toggle_styles_table_cells_not_pipes() {
    // select-all + bold over a doc containing a table: cells get **...**,
    // the table structure (pipes/delimiter) is untouched, and code blocks
    // are skipped entirely
    let src = "| h |\n|---|\n| a |\n\n```\ncode\n```\n";
    let (s, _) = run(src, 0, |e| {
        e.sel = Selection::range(0, e.source().len());
        e.toggle_strong();
    });
    assert!(s.contains("| **h** |"), "{s:?}");
    assert!(s.contains("| **a** |"), "{s:?}");
    assert!(s.contains("|---|"), "delimiter intact: {s:?}");
    assert!(s.contains("```\ncode\n```"), "code block not styled: {s:?}");
    // and the table still parses as a table
    let parsed = slint_markdown_core::parse::parse(&s);
    assert!(matches!(parsed.blocks[0].kind, slint_markdown_core::model::BlockKind::Table { .. }), "still a table: {s:?}");
}

#[test]
fn toggle_strong_in_table_preserves_escaped_pipe() {
    // regression: un-bolding a cell containing `\|` used to delete the
    // backslash (the escape byte was mis-counted as a bold marker), turning
    // `| X\|YAlice |` into `| X|YAlice |` and splitting the cell
    let bs = char::from(92u8);
    let src = format!("| X{bs}|YAlice | 30 |\n|---|---|\n| a | b |\n");
    let mut ed = Editor::new(&src);
    ed.sel = Selection::range(0, src.len());
    ed.toggle_strong();
    assert!(ed.source().contains(&format!("**X{bs}|YAlice**")), "bold applied: {:?}", ed.source());
    ed.sel = Selection::range(0, ed.source().len());
    ed.toggle_strong();
    assert_eq!(ed.source(), src, "unbold restores the exact source (backslash intact)");
}

#[test]
fn ctrl_k_over_partial_link_retargets_url() {
    // selecting across a link's `](` boundary must not corrupt the source:
    // the whole link's destination is retargeted (web-editor behavior)
    let src = "see [my link](https://x.example) now\n";
    let s = src.find("nk](ht").unwrap();
    let e = s + "nk](ht".len();
    let (s2, _) = run(src, 0, |ed| {
        ed.sel = Selection::range(s, e);
        ed.toggle_link("https://new.example");
    });
    assert_eq!(s2, "see [my link](https://new.example) now\n", "link retargeted, source intact: {s2:?}");
    // selecting exactly the link text still unwraps it
    let ts = src.find("my link").unwrap();
    let (s3, _) = run(src, 0, |ed| {
        ed.sel = Selection::range(ts, ts + 7);
        ed.toggle_link("https://new.example");
    });
    assert_eq!(s3, "see my link now\n", "exact text unwrap: {s3:?}");
}

#[test]
fn enter_on_empty_line_in_fence_exits_block() {
    // Typora behavior: Enter on an empty line inside a fenced code block
    // closes the fence and lands in a fresh paragraph
    let src = "```rust\nfn x() {}\n\n```\n";
    let empty_line = src.find("\n\n").unwrap() + 1; // the empty line offset
    let (s, sel) = run(src, empty_line, |e| e.newline());
    assert!(s.contains("```\n"), "fence closed: {s:?}");
    assert!(s.ends_with("\n\n") || s.contains("\n\n"), "blank line after: {s:?}");
    assert!(sel.head > src.len() - 5, "caret moved below: {sel:?} {s:?}");
    // Enter on a NON-empty code line still just continues inside the block
    let code_line = src.find("fn x").unwrap();
    let (s2, _) = run(src, code_line + 2, |e| e.newline());
    assert!(s2.starts_with("```rust\nfn"), "still inside fence: {s2:?}");
    assert!(!s2.contains("```\n\n"), "no premature close: {s2:?}");
}

#[test]
fn delete_on_fence_line_is_noop() {
    let src = "```rust\nfn x() {}\n```\n";
    let (s, _) = run(src, 0, |e| {
        e.delete_forward();
        e.delete_forward();
        e.delete_forward();
    });
    assert_eq!(s, src, "fence and content intact: {s:?}");
}

#[test]
fn enter_on_pipe_line_without_trailing_pipe_counts_cells() {
    // "| a | b" (no trailing pipe) is a 2-cell header: the auto delimiter
    // must have 2 columns, and a body row is appended
    let nl = char::from(10u8); let src1 = format!("| a | b{nl}");
    let (s, sel) = run(&src1, 7, |e| e.newline());
    assert_eq!(s.lines().count(), 3, "body row appended: {s:?}");
    assert!(s.contains("|---|---|"), "2-col delimiter: {s:?}");
    assert!(sel.head > s.find("---").unwrap());
    // trailing-pipe form still matches
    let src2 = format!("| a | b |{nl}");
    let (s2, _) = run(&src2, 9, |e| e.newline());
    assert!(s2.contains("|---|---|"), "2-col delimiter: {s2:?}");
}

#[test]
fn intraword_star_emphasis_toggle_roundtrip() {
    // select "bar" inside foo*bar*baz and un-italic: markers removed
    let mut ed = Editor::new("foo*bar*baz\n");
    ed.sel = Selection::range(4, 7);
    ed.toggle_emphasis();
    assert_eq!(ed.source(), "foobarbaz\n");
    // re-apply mid-word: produces exactly foo*bar*baz
    ed.sel = Selection::range(3, 6);
    ed.toggle_emphasis();
    assert_eq!(ed.source(), "foo*bar*baz\n");
    // same for strong intraword
    let mut ed = Editor::new("foo**bar**baz\n");
    ed.sel = Selection::range(5, 8);
    ed.toggle_strong();
    assert_eq!(ed.source(), "foobarbaz\n");
}

#[test]
fn setext_enter_never_dangles_underline() {
    // mid-title: two setext headings, both underlines intact
    let (s, _) = run("Title line\n==========\n\nbody\n", 5, |e| e.newline());
    assert_eq!(s, "Title\n=====\n\n line\n==========\n\nbody\n");
    // title end: blank line after the whole heading block
    let (s2, _) = run("Title line\n==========\n\nbody\n", 10, |e| e.newline());
    assert_eq!(s2, "Title line\n==========\n\n\nbody\n");
    // on the underline line: same
    let (s3, _) = run("Title line\n==========\n\nbody\n", 11, |e| e.newline());
    assert_eq!(s3, "Title line\n==========\n\n\nbody\n");
}

#[test]
fn backspace_at_rule_start_removes_rule() {
    let (s, sel) = run("para\n\n---\n\nafter\n", 6, |e| e.backspace());
    assert_eq!(s, "para\n\nafter\n");
    assert_eq!(sel, Selection::caret(6));
}

#[test]
fn multiline_paste_never_autolinks_or_rewrites() {
    // raw splice: pasting multi-line markdown must not rewrite any line
    // (a trailing newline must not trigger URL autolinking of a link def)
    let host = "# Host\n\npara\n";
    let clip = "[docs]: https://example.com/docs\n\nsee [the docs][docs]\n";
    let mut ed = Editor::new(host);
    ed.sel = Selection::caret(host.len());
    ed.insert_text(clip);
    assert_eq!(ed.source(), format!("{host}{clip}"));
}

#[test]
fn shift_left_at_content_start_does_not_cover_concealed_marker() {
    // caret at the heading content start; Shift+Left must stop at the
    // marker's visible side, never selecting the concealed `# ` bytes
    let mut ed = Editor::new("# Head\n\npara\n");
    ed.sel = Selection::caret(2);
    ed.move_left(true);
    assert!(ed.sel.head >= 2, "head {} must not enter the concealed marker", ed.sel.head);
    // same at an h2 mid-document
    let mut ed = Editor::new("para\n\n## Head2\n");
    ed.sel = Selection::caret(9);
    ed.move_left(true);
    assert!(ed.sel.head >= 9, "head {} must not enter `## `", ed.sel.head);
}

#[test]
fn shift_right_at_marker_start_does_not_cover_concealed_marker() {
    let mut ed = Editor::new("# Head\n");
    ed.sel = Selection::caret(0);
    ed.move_right(true);
    assert!(ed.sel.head <= 0 + 0 || ed.sel.head == 0, "head {} must not enter the marker", ed.sel.head);
}

#[test]
fn set_image_size_rewrites_construct() {
    // inline image -> <img> with size (a size cannot live in the Markdown
    // URL: `=WxH` after a space stops the construct parsing as an image)
    let mut ed = Editor::new("before ![alt text](C:/x/y.png) after\n");
    let c = ed.source().find("![alt text]").unwrap()..ed.source().find(") after").unwrap() + 1;
    ed.set_image_size(c.clone(), 120, 80);
    assert_eq!(
        ed.source(),
        "before <img src=\"C:/x/y.png\" alt=\"alt text\" width=\"120\" height=\"80\"> after\n"
    );
    // undo restores the markdown form
    ed.undo();
    assert_eq!(ed.source(), "before ![alt text](C:/x/y.png) after\n");
    // re-sizing the <img> replaces the size attributes instead of stacking
    let c = ed.source().find("![alt text]").unwrap()..ed.source().find(") after").unwrap() + 1;
    ed.set_image_size(c.clone(), 120, 80);
    let c = ed.source().find("<img").unwrap()..ed.source().find("> after").unwrap() + 1;
    ed.set_image_size(c, 300, 200);
    assert_eq!(
        ed.source(),
        "before <img src=\"C:/x/y.png\" alt=\"alt text\" width=\"300\" height=\"200\"> after\n"
    );
    // a URL containing ')' is safe because the caller passes the exact
    // construct range (no rescan for the first ')')
    let mut ed = Editor::new("x ![a](C:/dir(1)/y.png) z\n");
    let c = ed.source().find("![a]").unwrap()..ed.source().find(") z").unwrap() + 1;
    ed.set_image_size(c, 64, 48);
    assert_eq!(ed.source(), "x <img src=\"C:/dir(1)/y.png\" alt=\"a\" width=\"64\" height=\"48\"> z\n");
    // reference-style image resolves through link_urls and becomes an <img>
    let mut ed = Editor::new("x ![pic][r1] z\n\n[r1]: C:/x/y.png\n");
    let c = ed.source().find("![pic]").unwrap()..ed.source().find("] z").unwrap() + 1;
    ed.set_image_size(c, 90, 60);
    assert_eq!(ed.source(), "x <img src=\"C:/x/y.png\" alt=\"pic\" width=\"90\" height=\"60\"> z\n\n[r1]: C:/x/y.png\n");
    // existing <img> tag still gets width/height attributes
    let mut ed = Editor::new("a <img src=\"C:/x/y.png\" width=\"10\"> b\n");
    let c = ed.source().find("<img").unwrap()..ed.source().find("> b").unwrap() + 1;
    ed.set_image_size(c, 50, 40);
    assert_eq!(ed.source(), "a <img src=\"C:/x/y.png\" alt=\"\" width=\"50\" height=\"40\"> b\n");
}

#[test]
fn footnote_def_text_for_hover() {
    let ed = Editor::new("see the note[^1] here\n\n[^1]: the definition text with more words\n");
    let off = ed.source().find("[^1]").unwrap();
    assert_eq!(
        ed.footnote_def_text(off).as_deref(),
        Some("the definition text with more words")
    );
    // not over a footnote ref -> None
    assert!(ed.footnote_def_text(0).is_none());
}

#[test]
fn toggle_marker_multiblock_selection_survives_reparse_block_shrink() {
    // A setext underline (`===`) directly after a text line merges the two
    // lines into ONE heading block. Toggling an inline marker over a
    // multi-block selection edits blocks last-to-first and reparses after
    // each edit; if the block vec shrinks, stale block indices must not be
    // used (regression: index-out-of-bounds panic found by fuzzing).
    use slint_markdown_core::Editor;
    let src = "aaa\n===\nbbb\nccc\nddd\neee\nfff\nggg\nhhh\niii\njjj\n";
    let mut ed = Editor::new(src);
    ed.select_all();
    ed.toggle_inline_code(); // must not panic
    let out = ed.source();
    assert!(out.contains('`'), "code markers applied: {out:?}");
    // undo restores byte-exact
    while ed.undo() {}
    assert_eq!(ed.source(), src);
    // same for strong over a selection spanning a table + paragraphs
    let src2 = "para one\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\npara two\npara three\n";
    let mut ed2 = Editor::new(src2);
    ed2.select_all();
    ed2.toggle_strong();
    let out2 = ed2.source();
    assert!(out2.contains("**"), "strong applied: {out2:?}");
    assert!(out2.contains('|'), "table pipes preserved: {out2:?}");
    while ed2.undo() {}
    assert_eq!(ed2.source(), src2);
}

#[test]
fn enter_at_setext_col0_breaks_off_paragraph_no_stray_underline() {
    use slint_markdown_core::Editor;
    use slint_markdown_core::doc::Selection;
    let src = "Setext title\n==========\n";
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(0);
    ed.newline();
    let out = ed.source();
    assert!(!out.contains("\n=\n"), "no stray one-char underline: {out:?}");
    assert!(out.starts_with("\n\nSetext title\n=========="), "blank paragraph above title: {out:?}");
    while ed.undo() {}
    assert_eq!(ed.source(), src);
}

#[test]
fn enter_on_rule_line_lands_on_fresh_line_after_rule() {
    use slint_markdown_core::Editor;
    use slint_markdown_core::doc::Selection;
    // blank line already after the rule: caret moves there, source unchanged
    let src = "para\n\n---\n\nafter\n";
    let mut ed = Editor::new(src);
    let rule_at = src.find("---").unwrap();
    ed.sel = Selection::caret(rule_at);
    ed.newline();
    assert_eq!(ed.source(), src, "blank line exists: source unchanged");
    assert_eq!(ed.sel.head, rule_at + 4, "caret on the blank line after the rule");
    while ed.undo() {}
    assert_eq!(ed.source(), src);
    // content directly after the rule: a blank separator is inserted
    let src2 = "para\n\n---\nafter\n";
    let mut ed2 = Editor::new(src2);
    let rule_at2 = src2.find("---").unwrap();
    ed2.sel = Selection::caret(rule_at2);
    ed2.newline();
    assert_eq!(ed2.source(), "para\n\n---\n\nafter\n");
    assert_eq!(ed2.sel.head, rule_at2 + 4);
    while ed2.undo() {}
    assert_eq!(ed2.source(), src2);
    // rule at EOF
    let src3 = "para\n\n---";
    let mut ed3 = Editor::new(src3);
    ed3.sel = Selection::caret(src3.len());
    ed3.newline();
    assert_eq!(ed3.source(), "para\n\n---\n");
    while ed3.undo() {}
    assert_eq!(ed3.source(), src3);
}

#[test]
fn doc_start_snaps_to_first_visible_byte() {
    // Ctrl+Home / Ctrl+Left / Up at the document start must land on the
    // first VISIBLE byte, never inside a concealed "# "
    let mut ed = Editor::new("# Hi\n");
    ed.sel = Selection::caret(3);
    ed.move_doc_start(false);
    assert_eq!(ed.sel.head, 2, "doc start = first visible byte past '# '");
    ed.move_left(false);
    assert_eq!(ed.sel.head, 2, "left at doc start stays on first visible byte");
    let mut ed2 = Editor::new("# Hi\n");
    ed2.sel = Selection::caret(2);
    ed2.move_word_left(false);
    assert_eq!(ed2.sel.head, 2, "ctrl+left at doc start stays visible");
    ed2.type_char('X');
    assert_eq!(ed2.source(), "# XHi\n", "typing never inserts before the '#'");
}

#[test]
fn crlf_and_cr_normalize_on_load() {
    let ed = Editor::new("a\r\nb\rc\n");
    assert_eq!(ed.source(), "a\nb\nc\n");
}

#[test]
fn left_from_table_row_start_goes_to_prev_visible_line_end() {
    let src = "| h |\n|---|\n| a |\n\npara\n";
    // Alice-row equivalent: start of "| a |" line
    let row = src.find("| a |").unwrap();
    let (_, sel) = run(src, row, |e| e.move_left(false));
    // must land at the end of the header row (before its trailing pipe),
    // never inside the concealed delimiter row
    let h_end = src.find("| a |").unwrap() - 1; // the '\n' after header row... compute properly below
    let _ = h_end;
    assert_eq!(sel.head, 5, "left from row start -> end of header row (before its newline), got {}", sel.head);
}

#[test]
fn shift_left_extends_across_inline_markers() {
    // "aa `bb` cc": shift+left from after the closing backtick must keep
    // moving left across the concealed marker instead of stalling
    let src = "aa `bb` cc\n";
    let close = src.find("` cc").unwrap(); // caret right after closing backtick
    let mut ed = Editor::new(src);
    ed.sel = Selection::caret(close);
    for _ in 0..3 {
        ed.move_left(true);
    }
    assert!(ed.sel.head < close - 2, "shift+left crossed the marker: head {}", ed.sel.head);
    assert!(ed.sel.head <= 3, "never inside the backticks: head {}", ed.sel.head);
}

#[test]
fn select_word_trims_punctuation_and_concealed_inside() {
    let (_s, sel) = run("end. next", 1, |e| e.select_word());
    assert_eq!(sel, Selection::range(0, 3), "trailing '.' trimmed");
    let (_s, sel) = run("see foot[^1] here\n\n[^1]: def\n", 4, |e| e.select_word());
    let s = "see foot[^1] here\n\n[^1]: def\n";
    assert_eq!(&s[sel.start()..sel.end()], "foot", "concealed [^ inside token cuts the selection");
    // URL stays whole
    let (_s, sel) = run("go https://x.example.org now", 10, |e| e.select_word());
    assert_eq!(&"go https://x.example.org now"[sel.start()..sel.end()], "https://x.example.org");
}

#[test]
fn select_word_on_image_selects_construct() {
    let src = "a ![alt text](shots/red.png) b\n";
    let alt = src.find("alt text").unwrap() + 2;
    let (_s, sel) = run(src, alt, |e| e.select_word());
    assert_eq!(&src[sel.start()..sel.end()], "![alt text](shots/red.png)");
}

#[test]
fn tab_nests_quote_level_not_spaces() {
    let (s, _) = run("> quote\n", 4, |e| e.indent(false));
    assert_eq!(s, "> > quote\n");
}

#[test]
fn tab_on_nested_list_adds_exactly_one_level() {
    let (s, _) = run("  - deep\n", 6, |e| e.indent(false));
    assert_eq!(s, "    - deep\n", "indent 2 + one level = 4, got {s:?}");
    let (s2, _) = run("- top\n", 3, |e| e.indent(false));
    assert_eq!(s2, "  - top\n");
}

#[test]
fn enter_in_footnote_def_indents_continuation() {
    let (s, _) = run("[^1]: note text\n", 6, |e| e.newline());
    assert_eq!(s, "[^1]: \n    note text\n");
}

#[test]
fn enter_on_empty_line_inside_fence_not_above_close_keeps_fence() {
    let src = "```\na\n\nb\n```\n";
    let empty = src.find("\n\n").unwrap() + 1; // the empty line
    let (s, _) = run(src, empty, |e| e.newline());
    assert_eq!(s, "```\na\n\n\nb\n```\n", "fence must not close mid-block: {s:?}");
}

#[test]
fn select_all_bold_wraps_each_list_line_not_blank_lines() {
    let src = "- aaa\n- bbb\n\n- ccc\n\npara\n";
    let mut ed = Editor::new(src);
    ed.select_all();
    ed.toggle_strong();
    assert_eq!(ed.source(), "- **aaa**\n- **bbb**\n\n- **ccc**\n\n**para**\n", "got {:?}", ed.source());
}

#[test]
fn inline_toggle_is_noop_inside_code_block() {
    let src = "```\nfn main() {}\n```\n";
    let mid = src.find("main").unwrap() + 2;
    let (s, _) = run(src, mid, |e| e.toggle_strong());
    assert_eq!(s, src, "bold inside a fence is a no-op");
    let (s2, _) = run(src, mid, |e| {
        e.sel = Selection::range(mid - 2, mid + 2);
        e.toggle_strong();
    });
    assert_eq!(s2, src, "selection inside a fence is a no-op");
}

#[test]
fn empty_caret_toggle_at_line_start_wraps_after_prefix() {
    let (s, _) = run("# Title\n", 0, |e| e.toggle_strong());
    assert_eq!(s, "# **Title**\n", "caret 0 + Ctrl+B wraps the word past the '# ': {s:?}");
    let (s2, _) = run("- item\n", 0, |e| e.toggle_strong());
    assert_eq!(s2, "- **item**\n");
}

#[test]
fn caret_never_lands_inside_structural_zones() {
    // K1: right at the end of the last code line skips the closing fence line
    let mut ed = Editor::new("para\n\n```rust\nlet a = 1;\n```\n\nafter\n");
    let e = ed.source().find("let a = 1;").unwrap() + 10;
    ed.sel = Selection::caret(e);
    ed.move_right(false);
    let h1 = ed.sel.head;
    ed.move_right(false);
    let h2 = ed.sel.head;
    ed.insert_text("X");
    assert!(!ed.source().contains("```X"), "fence intact: {:?}", ed.source());
    assert!(h1 > e && h2 > h1, "caret moved forward past the fence: {h1} {h2}");
    // K2: Home/Left on a nested list item land at content start / prev line end
    let mut ed = Editor::new("- item one\n  - nested item\n- item two\n");
    let n = ed.source().find("nested").unwrap();
    ed.sel = Selection::caret(n);
    ed.move_line_start(false);
    assert_eq!(ed.sel.head, 15, "Home -> content start of nested item");
    ed.sel = Selection::caret(n);
    ed.move_left(false);
    assert_eq!(ed.sel.head, 10, "Left -> end of previous item, never inside `  - `");
    ed.insert_text("X");
    assert!(ed.source().contains("item oneX"), "typing appends at prev line end: {:?}", ed.source());
    assert!(ed.source().contains("  - nested item"), "nested item intact: {:?}", ed.source());
    // and via Home the insert lands at the nested content start
    ed.sel = Selection::caret(n);
    ed.move_line_start(false);
    ed.insert_text("X");
    assert!(ed.source().contains("- Xnested item"), "typing safe at content start: {:?}", ed.source());
    // K3: Left from the first body cell lands in the header's last cell
    let mut ed = Editor::new("| A | B |\n| --- | --- |\n| c1 | c2 |\n\nafter\n");
    let c1 = ed.source().find("c1").unwrap();
    ed.sel = Selection::caret(c1);
    ed.move_line_start(false);
    ed.move_left(false);
    ed.insert_text("X");
    assert!(ed.source().contains("BX"), "X landed inside header cell: {:?}", ed.source());
    assert!(ed.source().contains("| --- |"), "table delimiter intact: {:?}", ed.source());
    // K4: arrows skip the footnote-def label
    let mut ed = Editor::new("ref [^fn1] here\n\n[^fn1]: the note\n");
    let d = ed.source().find("the note").unwrap();
    ed.sel = Selection::caret(d);
    ed.move_line_start(false);
    for _ in 0..6 { ed.move_left(false); }
    ed.insert_text("X");
    assert!(ed.source().contains("[^fn1]: the note"), "label intact: {:?}", ed.source());
}

#[test]
fn toggle_splits_selection_touching_construct_edge() {
    // selecting the LAST word of a bold construct and pressing bold splits it
    // (only the selection loses the style), instead of unwrapping everything
    let (s, _) = run_sel("Plain **bold middle** tail\n", 13, 19, |e| e.toggle_strong());
    assert_eq!(s, "Plain **bold** middle tail\n", "edge split: {s:?}");
    // italic with underscore delimiter reuses `_`, not `*`
    let (s, _) = run_sel("Plain _ital end_ tail\n", 12, 15, |e| e.toggle_emphasis());
    assert_eq!(s, "Plain _ital_ end tail\n", "underscore split: {s:?}");
    // strikethrough
    let (s, _) = run_sel("Plain ~~strike me~~ tail\n", 15, 17, |e| e.toggle_strikethrough());
    assert_eq!(s, "Plain ~~strike~~ me tail\n", "strike split: {s:?}");
    // selecting the FIRST word (touches the content start)
    let (s, _) = run_sel("**aa bb** cc\n", 2, 4, |e| e.toggle_strong());
    assert_eq!(s, "aa **bb** cc\n", "left-edge split: {s:?}");
    // whole content still unwraps
    let (s, _) = run_sel("Plain **bold middle** tail\n", 8, 19, |e| e.toggle_strong());
    assert_eq!(s, "Plain bold middle tail\n", "whole content unwraps: {s:?}");
}

#[test]
fn ctrl_k_inside_existing_link_edits_url_not_text() {
    // caret inside a link: Ctrl+K retargets the destination instead of
    // nesting `[](url)` into the link text
    let src = "see [link](https://example.com) now\n";
    let off = src.find("link").unwrap() + 2;
    let (s, _) = run(src, off, |e| {
        e.sel = Selection::caret(off);
        e.toggle_link("https://new.org");
    });
    assert_eq!(s, "see [link](https://new.org) now\n", "caret-in-link: {s:?}");
    // partial selection inside the link text retargets the URL too
    let ts = src.find("link").unwrap();
    let (s2, _) = run(src, 0, |e| {
        e.sel = Selection::range(ts, ts + 2);
        e.toggle_link("https://y.org");
    });
    assert_eq!(s2, "see [link](https://y.org) now\n", "partial-link: {s2:?}");
}

#[test]
fn drop_replace_maps_offset_through_construct_expansion() {
    // dropping onto a selection that covers a construct's CONTENT also deletes
    // the construct's markers; the insert offset must be mapped through the
    // actual deleted ranges, not the raw selection
    let src = "# H\n\nPlain para with **bold middle** tail\n";
    let mut ed = Editor::new(src);
    let s = src.find("bold middle").unwrap();
    let e = s + "bold middle".len();
    let hit = s + 3; // drop inside the selection
    ed.drop_replace(Some((s, e)), hit, "AAA");
    assert_eq!(ed.source(), "# H\n\nPlain para with AAA tail\n", "drop replaced construct: {:?}", ed.source());
    ed.undo();
    assert_eq!(ed.source(), src, "one undo restores byte-exact");
}

#[test]
fn caret_rests_at_empty_marker_line_end() {
    // an empty quote/list line still has a caret position at the marker's
    // content start: Enter at the end of "> aa" then typing must land on the
    // NEW `> ` line, not be snapped onto the next existing line
    let mut ed = Editor::new("> aa\n> bb\n");
    ed.sel = Selection::caret(4); // end of "> aa"
    ed.newline();
    assert_eq!(ed.source(), "> aa\n> \n> bb\n");
    ed.insert_text("X");
    assert_eq!(ed.source(), "> aa\n> X\n> bb\n", "typed on the new quote line: {:?}", ed.source());
    // same for an empty bullet line
    let mut ed = Editor::new("- \n");
    ed.sel = Selection::caret(2);
    ed.insert_text("X");
    assert_eq!(ed.source(), "- X\n");
}

// ---- round-9 fixes (v114): hard breaks, callout tags, footnote order,
//      setext delete, fence clamp ----

#[test]
fn typing_inside_hard_break_zone_inserts_before_spaces() {
    // the two trailing spaces (4..6) are the hard break; typing at 4, 5 or 6
    // (zone / line end) must land BEFORE them, keeping the break intact
    let src = "para  \nnext\n";
    for at in [4usize, 5, 6] {
        let (s, _) = run(src, at, |e| e.insert_text("X"));
        assert_eq!(s, "paraX  \nnext\n", "typing at {at} must keep the hard break");
    }
}

#[test]
fn backspace_in_hard_break_zone_does_not_delete_spaces() {
    let src = "para  \nnext\n";
    let (s, sel) = run(src, 6, |e| e.backspace());
    assert_eq!(s, src, "concealed break bytes are not deleted");
    assert!(sel.head <= 4, "caret skips past the zone: {sel:?}");
}

#[test]
fn enter_in_hard_break_zone_does_not_orphan_spaces() {
    let src = "para  \nnext\n";
    let (s, _) = run(src, 5, |e| e.newline());
    assert!(s.starts_with("para  \n"), "spaces stay on the first line: {s:?}");
}

#[test]
fn typing_inside_callout_tag_snaps_past_tag() {
    let src = "> [!NOTE]\n> body\n";
    let tag = src.find("N").unwrap(); // inside [!NOTE]
    let (s, _) = run(src, tag, |e| e.insert_text("X"));
    assert_eq!(s, "> [!NOTE]\n> Xbody\n", "typed char lands on the body line, tag intact: {s:?}");
}

#[test]
fn delete_at_setext_title_end_does_not_merge_underline() {
    let src = "Title\n=====\n\npara\n";
    let (s, _) = run(src, 5, |e| e.delete_forward());
    assert_eq!(s, src, "delete at the title end must not eat the underline");
}

#[test]
fn left_at_footnote_def_start_stays_put() {
    // the footnote def sits at source offset 0 but renders at the document
    // end — Left at its content start must not jump to the source-order end
    let src = "[^a]: def line\n\npara\n";
    let cs = src.find("def").unwrap();
    let (s, sel) = run(src, cs, |e| e.move_left(false));
    assert_eq!(s, src);
    assert_eq!(sel.head, cs, "caret stays at the def content start: {sel:?}");
}

#[test]
fn left_from_first_fence_line_stays_at_content() {
    let src = "```rust\ncode\n```\n";
    let (s, sel) = run(src, 8, |e| e.move_left(false));
    assert_eq!(s, src);
    assert_eq!(sel.head, 8, "no visible position before the fence: {sel:?}");
}

#[test]
fn typing_after_callout_tag_lands_on_body_line() {
    // the tag line of a callout has no editable position after [!TAG]:
    // typing there would expose the raw tag (the line would stop being a
    // callout) — the insert must go to the body line
    let src = "> [!NOTE]\n> body\n";
    let after_tag = src.find(']').unwrap() + 1; // right after ]
    let (s, _) = run(src, after_tag, |e| e.insert_text("X"));
    assert_eq!(s, "> [!NOTE]\n> Xbody\n", "X lands on the callout body: {s:?}");
}
